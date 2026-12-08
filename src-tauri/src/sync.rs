use super::*;
use openssl::{hash::MessageDigest, pkcs5::pbkdf2_hmac, rand::rand_bytes, symm::{encrypt_aead,decrypt_aead,Cipher}};
use serde_json::{json,Value};
fn derive(pass:&str,salt:&[u8])->Result<[u8;32],String>{
 if pass.len()<12 || pass.len()>1024{return Err("Use a transfer passphrase of 12 to 1024 bytes.".into());}
 let mut key=[0;32];pbkdf2_hmac(pass.as_bytes(),salt,600_000,MessageDigest::sha256(),&mut key).map_err(err)?;Ok(key)
}
#[tauri::command]
pub async fn sync_export(state:State<'_,AppState>,passphrase:String)->Result<String,String>{
 let profiles=state.store.lock().map_err(err)?.profiles.clone();
 tauri::async_runtime::spawn_blocking(move||{
  let mut records=Vec::new();
  for profile in profiles { let login=stored_secret(&profile.id,&profile.auth)?;let sudo=stored_secret(&profile.id,"sudo")?;records.push(json!({"profile":profile,"login":login,"sudo":sudo})); }
  let mut salt=[0;16];let mut nonce=[0;12];rand_bytes(&mut salt).map_err(err)?;rand_bytes(&mut nonce).map_err(err)?;
  let key=derive(&passphrase,&salt)?;let mut tag=[0;16];
  let data=encrypt_aead(Cipher::aes_256_gcm(),&key,Some(&nonce),b"easyssh-sync-v1",&serde_json::to_vec(&records).map_err(err)?,&mut tag).map_err(err)?;
  Ok(json!({"format":"easyssh-sync-v1","salt":STANDARD_NO_PAD.encode(salt),"nonce":STANDARD_NO_PAD.encode(nonce),"tag":STANDARD_NO_PAD.encode(tag),"data":STANDARD_NO_PAD.encode(data)}).to_string())
 }).await.map_err(err)?
}
#[tauri::command]
pub async fn sync_import(app:tauri::AppHandle,state:State<'_,AppState>,passphrase:String,encrypted:String)->Result<usize,String>{
 if encrypted.len()>16*1024*1024{return Err("Transfer file is too large.".into());}
 let records:Vec<Value>=tauri::async_runtime::spawn_blocking(move||->Result<Vec<Value>,String>{
  let value:Value=serde_json::from_str(&encrypted).map_err(|_|"Invalid transfer file")?;
  if value["format"]!="easyssh-sync-v1"{return Err("Unsupported transfer format".into());}
  let decode=|field:&str|STANDARD_NO_PAD.decode(value[field].as_str().unwrap_or("")).map_err(|_|"Invalid encrypted data".to_string());
  let salt=decode("salt")?;let nonce=decode("nonce")?;let tag=decode("tag")?;
  if salt.len()!=16||nonce.len()!=12||tag.len()!=16{return Err("Invalid transfer file".into());}
  let key=derive(&passphrase,&salt)?;
  let plaintext=decrypt_aead(Cipher::aes_256_gcm(),&key,Some(&nonce),b"easyssh-sync-v1",&decode("data")?,&tag).map_err(|_|"Wrong passphrase or damaged transfer file")?;
  serde_json::from_slice(&plaintext).map_err(|_|"Invalid transfer contents".into())
 }).await.map_err(err)??;
 if records.len()>1000{return Err("Too many connections in transfer file".into());}
 let mut prepared=Vec::new();
 for record in records {
  let mut profile:Profile=serde_json::from_value(record["profile"].clone()).map_err(err)?;
  let login=record["login"].as_str().ok_or("Missing credential")?.to_owned();let sudo=record["sudo"].as_str().ok_or("Missing sudo credential")?.to_owned();
  if profile.name.is_empty()||profile.name.len()>100||profile.host.is_empty()||profile.host.len()>253||profile.username.is_empty()||profile.username.len()>256||profile.port==0||!["key","password"].contains(&profile.auth.as_str())||login.len()>2400||sudo.len()>2400||profile.key_path.len()>4096||profile.group.len()>100{return Err("Invalid connection in transfer file".into());}
  profile.id=uuid::Uuid::new_v4().to_string();prepared.push((profile,login,sudo));
 }
 let mut store=state.store.lock().map_err(err)?;
 let result=(||{
  for (profile,login,sudo) in &prepared {if !login.is_empty(){entry(&profile.id,&profile.auth)?.set_password(login).map_err(err)?;}if !sudo.is_empty(){entry(&profile.id,"sudo")?.set_password(sudo).map_err(err)?;}}
  let previous=store.profiles.len();store.profiles.extend(prepared.iter().map(|(p,_,_)|p.clone()));
  if let Err(e)=persist(&app,&store){store.profiles.truncate(previous);return Err(e);}Ok(prepared.len())
 })();
 if result.is_err(){
  #[cfg(any(not(mobile),target_os="android"))]
  for (profile,_,_) in &prepared {for kind in [&profile.auth[..],"sudo"] {if let Ok(entry)=entry(&profile.id,kind){let _=entry.delete_credential();}}}
 }
 result
}

#[cfg(test)]
mod tests {
 use super::*;
 #[test]
 fn transfer_encryption_rejects_wrong_passphrase_and_tampering(){
  let salt=[1;16];let nonce=[2;12];let key=derive("a sufficiently long passphrase",&salt).unwrap();let mut tag=[0;16];
  let data=encrypt_aead(Cipher::aes_256_gcm(),&key,Some(&nonce),b"easyssh-sync-v1",b"private credentials",&mut tag).unwrap();
  assert_eq!(decrypt_aead(Cipher::aes_256_gcm(),&key,Some(&nonce),b"easyssh-sync-v1",&data,&tag).unwrap(),b"private credentials");
  let wrong=derive("another long passphrase",&salt).unwrap();
  assert!(decrypt_aead(Cipher::aes_256_gcm(),&wrong,Some(&nonce),b"easyssh-sync-v1",&data,&tag).is_err());
  tag[0]^=1;assert!(decrypt_aead(Cipher::aes_256_gcm(),&key,Some(&nonce),b"easyssh-sync-v1",&data,&tag).is_err());
 }
}
