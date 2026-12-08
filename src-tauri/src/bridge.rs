use super::*;
use serde_json::{json, Value};
use std::sync::Arc;
#[derive(Clone, Serialize)]
pub struct Request { id: String, tool: String, arguments: Value, expires: u64 }
struct Inner { pending: Vec<Request>, replies: HashMap<String,mpsc::SyncSender<Value>> }
pub struct Bridge { inner: Arc<Mutex<Inner>>, enabled: Arc<std::sync::atomic::AtomicU64>, config: Mutex<Option<String>> }
impl Default for Bridge {
  fn default() -> Self { Self { config:Mutex::new(None), inner:Arc::new(Mutex::new(Inner {pending:vec![],replies:HashMap::new()})),enabled:Arc::new(std::sync::atomic::AtomicU64::new(0)) } }
}
#[tauri::command]
pub fn bridge_enable(state: State<Bridge>, enabled: bool) -> Result<Option<String>,String> {
  use std::sync::atomic::Ordering;
  *state.config.lock().map_err(err)?=None;
  let generation=state.enabled.fetch_add(1,Ordering::SeqCst)+1;
  { let mut inner=state.inner.lock().map_err(err)?; inner.pending.clear(); inner.replies.clear(); }
  if !enabled {
    #[cfg(any(not(mobile),target_os="android"))]
    match entry("mcp-bridge","config")?.delete_credential(){Ok(())|Err(keyring::Error::NoEntry)=>(),Err(e)=>return Err(err(e))}
    return Ok(None);
  }
  let saved=stored_secret("mcp-bridge","config")?;
  let saved:Option<Value>=if saved.is_empty(){None}else{Some(serde_json::from_str(&saved).map_err(err)?)};
  let bind=if let Some(value)=&saved {
    let url=value["url"].as_str().ok_or("Invalid saved MCP address")?;
    if !url.starts_with("http://127.0.0.1:"){return Err("Invalid saved MCP address".into());}
    url.trim_start_matches("http://").to_string()
  }else{"127.0.0.1:0".into()};
  let server=tiny_http::Server::http(&bind).map_err(|e|format!("Could not restore MCP port: {e}. Close another running easyssh instance or disable the bridge to reset it."))?;
  let address=server.server_addr().to_ip().ok_or("No local address")?;
  let token=saved.as_ref().and_then(|v|v["token"].as_str()).map(str::to_owned).unwrap_or_else(||uuid::Uuid::new_v4().to_string());
  let config=json!({"url":format!("http://{address}"),"token":token});
  entry("mcp-bridge","config")?.set_password(&config.to_string()).map_err(err)?;
  let inner=state.inner.clone();
  let active=state.enabled.clone();

  std::thread::spawn(move || {
    while active.load(Ordering::SeqCst)==generation {
      let Ok(Some(mut request))=server.recv_timeout(Duration::from_millis(200)) else {continue};
      let authorized=request.headers().iter().any(|h| h.field.equiv("Authorization") && h.value.as_str()==format!("Bearer {token}"));
      if !authorized || request.method()!=&tiny_http::Method::Post || request.url()!="/" || request.body_length().unwrap_or(0)>65536 {
        let _=request.respond(tiny_http::Response::empty(403)); continue;
      }
      let mut body=String::new();
      if request.as_reader().take(65537).read_to_string(&mut body).is_err() || body.len()>65536 { let _=request.respond(tiny_http::Response::empty(400));continue; }
      let Ok(value)=serde_json::from_str::<Value>(&body) else {let _=request.respond(tiny_http::Response::empty(400));continue;};
      let tool=value["tool"].as_str().unwrap_or("").to_string();
      if !["list_connections","list_sessions","read_terminal","open_connection","type_terminal"].contains(&tool.as_str()) {let _=request.respond(tiny_http::Response::empty(400));continue;}
      let id=uuid::Uuid::new_v4().to_string(); let (tx,rx)=mpsc::sync_channel(1);
      if let Ok(mut state)=inner.lock() {state.replies.insert(id.clone(),tx);state.pending.push(Request{id:id.clone(),tool,arguments:value["arguments"].clone(),expires:std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64 + 85000});}
      let result=rx.recv_timeout(Duration::from_secs(90)).unwrap_or(json!({"error":"Approval timed out or bridge disabled"}));
      if let Ok(mut state)=inner.lock(){state.replies.remove(&id);state.pending.retain(|r|r.id!=id);}
      let _=request.respond(tiny_http::Response::from_string(result.to_string()));
    }
  });
  *state.config.lock().map_err(err)?=Some(config.to_string());
  Ok(Some(config.to_string()))
}
#[tauri::command]
pub fn bridge_poll(state: State<Bridge>) -> Result<Vec<Request>,String> { Ok(std::mem::take(&mut state.inner.lock().map_err(err)?.pending)) }
#[tauri::command]
pub fn bridge_reply(state: State<Bridge>, id:String, result:Value) -> Result<(),String> {
  if let Some(tx)=state.inner.lock().map_err(err)?.replies.remove(&id) { let _=tx.send(result); } Ok(())
}

fn codex_directory() -> Option<std::path::PathBuf> {
  if cfg!(target_os="android") || cfg!(target_os="ios") {return None;}
  if let Some(path)=std::env::var_os("CODEX_HOME") {return Some(path.into());}
  std::env::var_os(if cfg!(windows){"USERPROFILE"}else{"HOME"}).map(|home|std::path::PathBuf::from(home).join(".codex"))
}
#[tauri::command]
pub fn codex_available() -> bool { codex_directory().is_some_and(|path|path.is_dir()) }
#[tauri::command]
pub fn bridge_add_codex(app:tauri::AppHandle,state:State<Bridge>) -> Result<String,String> {
  let config=state.config.lock().map_err(err)?.clone().ok_or("Enable the agent bridge first.")?;
  let dir=codex_directory().filter(|path|path.is_dir()).ok_or("Codex configuration directory was not found.")?;
  let node=std::env::var_os("PATH").and_then(|paths|std::env::split_paths(&paths).map(|p|p.join(if cfg!(windows){"node.exe"}else{"node"})).find(|p|p.is_file())).ok_or("Install Node.js and restart easyssh to add this MCP server.")?;
  let runtime=app.path().app_data_dir().map_err(err)?.join("mcp");
  fs::create_dir_all(&runtime).map_err(err)?;
  let script=runtime.join("mcp-server.mjs");
  fs::write(&script,include_str!("../../scripts/mcp-server.mjs")).map_err(err)?;
  let path=dir.join("config.toml");
  let original=match fs::read_to_string(&path){Ok(text)=>text,Err(e) if e.kind()==std::io::ErrorKind::NotFound=>String::new(),Err(e)=>return Err(err(e))};
  let mut document=original.parse::<toml_edit::DocumentMut>().map_err(|_|"Codex config.toml is invalid. Fix it before adding easyssh.")?;
  let mut server=toml_edit::Table::new();
  server["command"]=toml_edit::value(node.to_string_lossy().as_ref());
  let mut args=toml_edit::Array::new();args.push(script.to_string_lossy().as_ref());server["args"]=toml_edit::value(args);
  server["env"]["EASYSSH_MCP_CONFIG"]=toml_edit::value(config);
  document["mcp_servers"]["easyssh"]=toml_edit::Item::Table(server);
  if !original.is_empty(){fs::write(dir.join("config.toml.easyssh-backup"),&original).map_err(err)?;}
  let mut temp=tempfile::NamedTempFile::new_in(&dir).map_err(err)?;
  temp.write_all(document.to_string().as_bytes()).map_err(err)?;temp.as_file().sync_all().map_err(err)?;
  // Avoid overwriting changes made while this operation was preparing the update.
  if fs::read_to_string(&path).unwrap_or_default()!=original{return Err("Codex config changed. Try again.".into());}
  temp.persist(&path).map_err(err)?;
  Ok("Added to Codex. Restart Codex to load the tools. Re-add after enabling a new bridge session.".into())
}

#[tauri::command]
pub fn bridge_saved() -> Result<bool,String>{Ok(!stored_secret("mcp-bridge","config")?.is_empty())}
