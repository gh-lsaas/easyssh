use super::*;
use openssl::pkey::PKey;

pub(crate) fn authenticate(session: &Session, username: &str, path: &Path, passphrase: &str) -> Result<(), String> {
  let mut bytes=Vec::new();
  fs::File::open(path).map_err(|_|"Could not open private key. Check its path and file permissions.")?
    .take(1024*1024+1).read_to_end(&mut bytes).map_err(err)?;
  if bytes.len()>1024*1024 {return Err("Private key exceeds 1 MiB.".into());}
  if bytes.starts_with(b"PuTTY-User-Key-File-") {
    return Err("PuTTY PPK keys need conversion in PuTTYgen: Conversions > Export OpenSSH key. Then select the exported private key.".into());
  }
  let text=std::str::from_utf8(&bytes).unwrap_or("");
  if text.trim_start().starts_with("ssh-") || text.trim_start().starts_with("ecdsa-") || text.contains("BEGIN PUBLIC KEY") {
    return Err("Select the private key, not the .pub public key.".into());
  }
  if text.contains("BEGIN OPENSSH PRIVATE KEY") {
    let parsed=ssh_key::PrivateKey::from_openssh(text)
      .map_err(|_|"Invalid OpenSSH private key. Select the private key file, not its public key.")?;
    let parsed=if parsed.is_encrypted() {
      parsed.decrypt(passphrase.as_bytes()).map_err(|_|"Could not decrypt OpenSSH key. Check its passphrase.")?
    }else{parsed};
    if let Some(ed)=parsed.key_data().ed25519() {
      let key=PKey::private_key_from_raw_bytes(ed.private.as_ref(),openssl::pkey::Id::ED25519).map_err(err)?;
      let pem=String::from_utf8(key.private_key_to_pem_pkcs8().map_err(err)?).map_err(err)?;
      return session.userauth_pubkey_memory(username,None,&pem,None).map_err(|e|format!("Ed25519 authentication failed ({:?}): check the server's authorized_keys and username.",e.code()));
    }
    return session.userauth_pubkey_memory(username,None,text,if passphrase.is_empty(){None}else{Some(passphrase)})
      .map_err(|e|format!("OpenSSH key authentication failed ({:?}). Check the passphrase, algorithm, and server authorization.",e.code()));
  }
  let key=PKey::private_key_from_pem_passphrase(&bytes,passphrase.as_bytes())
    .or_else(|_|PKey::private_key_from_pkcs8_passphrase(&bytes,passphrase.as_bytes()))
    .or_else(|_|PKey::private_key_from_der(&bytes))
    .map_err(|_|"Could not decode the private key. Use OpenSSH, PEM, or PKCS#8/DER and check the passphrase.".to_string())?;
  let pem=key.private_key_to_pem_pkcs8().map_err(err)?;
  let pem=String::from_utf8(pem).map_err(err)?;
  session.userauth_pubkey_memory(username,None,&pem,None)
    .map_err(|_|"The server rejected this key or its algorithm. Check the username and authorized_keys on the server.".into())
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn openssh_ed25519_normalizes_without_changing_public_key() {
    let pair=ssh_key::private::Ed25519Keypair::from_seed(&[7;32]);
    let original=pair.public.as_ref().to_vec();
    let key=ssh_key::PrivateKey::new(pair.into(), "test").unwrap();
    let text=key.to_openssh(ssh_key::LineEnding::LF).unwrap();
    let parsed=ssh_key::PrivateKey::from_openssh(text.as_str()).unwrap();
    let ed=parsed.key_data().ed25519().unwrap();
    let normalized=PKey::private_key_from_raw_bytes(ed.private.as_ref(),openssl::pkey::Id::ED25519).unwrap();
    assert_eq!(original,normalized.raw_public_key().unwrap());
  }
  #[test]
  fn pkcs8_encodings_preserve_ed25519() {
    let key=PKey::generate_ed25519().unwrap();
    let der=key.private_key_to_der().unwrap();
    let restored=PKey::private_key_from_der(&der).unwrap();
    assert_eq!(key.raw_public_key().unwrap(),restored.raw_public_key().unwrap());
    let pem=restored.private_key_to_pem_pkcs8().unwrap();
    assert!(PKey::private_key_from_pem_passphrase(&pem,b"").is_ok());
  }
}
