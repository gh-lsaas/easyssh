import { save } from '@tauri-apps/plugin-dialog';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { writeFile } from '@tauri-apps/plugin-fs';
import { Channel, invoke } from '@tauri-apps/api/core';
type FileEntry = {name:string;path:string;directory:boolean;size:number|null};
type Directory = {path:string;parent:string;entries:FileEntry[]};
type Document = {path:string;content:string;revision:string};
type OpenDocument = Document & {session:string;original:string;crlf:boolean};
type Hooks = {confirm:(title:string,message:string)=>Promise<boolean>;notify:(message:unknown)=>void;onVisibility:(visible:boolean)=>void};
export class FileEditor {
  private session = '';
  private directory: Directory | null = null;
  private document: OpenDocument | null = null;
  private busy = false;
  private saving = false;
  private confirming = false;
  private generation = 0;
  private path: HTMLInputElement;
  private area: HTMLTextAreaElement;
  private saveButton: HTMLButtonElement;
  private status: HTMLElement;
  private uploadProgress: HTMLProgressElement;
  private title: HTMLElement;
  private fileName: HTMLElement;
  constructor(private panel:HTMLElement,private hooks:Hooks) {
    panel.innerHTML = `<header class="files-heading"><strong id="files-target">Files</strong><button id="files-close" aria-label="Close file editor">Close</button></header>
      <form class="file-path-form"><button type="button" id="files-parent" aria-label="Parent directory" title="Parent directory">&uarr;</button><input id="files-path" aria-label="Directory path" autocomplete="off" spellcheck="false"><button title="Open directory">Go</button><button type="button" id="files-refresh" title="Refresh directory">&#8635;</button></form>
      <div class="file-workspace"><nav id="file-list" aria-label="Files"></nav><section class="text-editor"><div class="editor-toolbar"><span id="file-name">No file open</span><button id="file-save" class="primary" disabled title="Save (Ctrl+S)">Save</button></div><textarea id="file-content" aria-label="File content" spellcheck="false" autocorrect="off" autocapitalize="off" autocomplete="off" wrap="off" disabled placeholder="Choose a text file to edit"></textarea></section></div><p id="file-status" role="status">UTF-8 text · Maximum 1 MiB</p>`;
    const q = <T extends HTMLElement>(selector:string)=>panel.querySelector<T>(selector)!;
    this.path=q<HTMLInputElement>('#files-path');this.area=q<HTMLTextAreaElement>('#file-content');this.saveButton=q<HTMLButtonElement>('#file-save');this.status=q('#file-status');this.title=q('#files-target');this.fileName=q('#file-name');
    this.uploadProgress = document.createElement('progress');
    this.uploadProgress.id = 'file-upload-progress';
    this.uploadProgress.setAttribute('aria-label', 'File upload progress');
    this.uploadProgress.hidden = true;
    this.status.before(this.uploadProgress);
    q('#files-close').onclick=()=>{void this.close();};
    q<HTMLFormElement>('.file-path-form').onsubmit=e=>{e.preventDefault();void this.list(this.path.value);};
    q('#files-parent').onclick=()=>{if(this.directory)void this.list(this.directory.parent);};
    q('#files-refresh').onclick=()=>{void this.list(this.directory?.path??'.');};
    this.area.oninput=()=>this.refreshDirty();this.saveButton.onclick=()=>{void this.save();};
    this.area.addEventListener('keydown',e=>{
      if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='s'){e.preventDefault();e.stopPropagation();void this.save();}
      if(e.key==='Tab'&&!e.ctrlKey&&!e.altKey&&!e.metaKey){e.preventDefault();const a=this.area.selectionStart,b=this.area.selectionEnd;this.area.setRangeText('  ',a,b,'end');this.refreshDirty();}
    });
    panel.addEventListener('keydown',e=>{if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='s'){e.preventDefault();e.stopPropagation();void this.save();}});
    void getCurrentWebview().onDragDropEvent(async event=>{
      if(this.panel.hidden)return;
      const payload=event.payload;
      const rect=this.panel.getBoundingClientRect();
      const inside='position' in payload && payload.position.x/devicePixelRatio>=rect.left && payload.position.x/devicePixelRatio<=rect.right && payload.position.y/devicePixelRatio>=rect.top && payload.position.y/devicePixelRatio<=rect.bottom;
      if(inside&&(payload.type==='over'||payload.type==='enter'))this.panel.classList.add('upload-hover');
      else this.panel.classList.remove('upload-hover');
      if(inside&&event.payload.type==='drop')await this.uploadPaths(event.payload.paths);
    }).catch(()=>{});
    window.addEventListener('beforeunload',e=>{if(this.dirty()){e.preventDefault();e.returnValue='';}});
  }
  private contextMenu(entry:FileEntry,x:number,y:number){
    document.querySelector('#file-context-menu')?.remove();
    const menu=document.createElement('div');menu.id='file-context-menu';menu.setAttribute('role','menu');
    for(const [label,action] of [['Download',()=>this.download(entry.path,false)],['Download with sudo',()=>this.download(entry.path,true)],['Read with sudo',()=>this.open(entry.path,true)]] as const){
      const button=document.createElement('button');button.textContent=label;button.setAttribute('role','menuitem');
      button.onclick=()=>{menu.remove();void action();};menu.append(button);
    }
    document.body.append(menu);const rect=menu.getBoundingClientRect();
    menu.style.left=`${Math.max(4,Math.min(x,innerWidth-rect.width-4))}px`;menu.style.top=`${Math.max(4,Math.min(y,innerHeight-rect.height-4))}px`;
    menu.querySelector('button')?.focus();
    const close=(e:Event)=>{if(e instanceof KeyboardEvent&&e.key!=='Escape')return;if(e.type==='pointerdown'&&menu.contains(e.target as Node))return;menu.remove();document.removeEventListener('pointerdown',close);document.removeEventListener('keydown',close);};
    document.addEventListener('pointerdown',close);document.addEventListener('keydown',close);
  }
  private async uploadPaths(paths:string[]){
    if(this.busy||this.saving||!this.directory)return;
    const directory=this.directory,session=this.session;
    if(!await this.hooks.confirm('Upload files?',`Upload ${paths.length} file(s) to ${directory.path}? Existing files are kept. Rename a file before uploading a replacement.`))return;
    if (session !== this.session || directory !== this.directory || this.busy || this.saving) return;
    this.busy = true;
    let completed = 0;
    let failure: string | undefined;
    this.uploadProgress.hidden = false;
    try {
      for (const source of paths) {
        if (session !== this.session) break;
        const name = source.split(/[\\/]/).pop()!;
        const label = `Uploading ${name} (${completed + 1}/${paths.length})`;
        this.status.textContent = label;
        this.uploadProgress.removeAttribute('value');
        const progress = new Channel<{sent: number; total: number}>();
        progress.onmessage = ({sent, total}) => {
          if (session !== this.session) return;
          if (sent === total) {
            this.uploadProgress.removeAttribute('value');
            this.status.textContent = `Finalizing ${name}…`;
          } else {
            this.uploadProgress.max = total;
            this.uploadProgress.value = sent;
            this.status.textContent = `${label} · ${Math.floor(sent * 100 / total)}%`;
          }
        };
        try {
          await invoke('upload_file', {sessionId: session, path: directory.path, name, source, progress});
          completed++;
        } finally {
          progress.onmessage = () => {};
        }
      }
    } catch (error) {
      failure = String(error);
      this.hooks.notify(error);
    } finally {
      this.uploadProgress.hidden = true;
      this.busy = false;
      if (session === this.session) {
        await this.list(directory.path);
        if (session === this.session) {
          this.status.textContent = failure
            ? `Uploaded ${completed}/${paths.length} · ${failure}`
            : `Uploaded ${completed} of ${paths.length} files`;
        }
      }
    }
  }
  private dirty(){return !!this.document&&this.area.value!==this.document.original;}
  private refreshDirty(){this.saveButton.disabled=this.saving||this.area.readOnly||!this.dirty();this.fileName.textContent=this.document?`${this.document.path}${this.dirty()?' • Unsaved':''}`:'No file open';}
  private async canDiscard(){
    if(this.saving){this.hooks.notify('Wait for the file save to finish.');return false;}
    if(!this.dirty())return true;if(this.confirming)return false;this.confirming=true;
    try{return await this.hooks.confirm('Discard unsaved edits?','Your changes have not been saved to the file.');}finally{this.confirming=false;}
  }
  async toggle(session:string,label:string){
    if(this.busy){this.hooks.notify('Wait for the current file request to finish.');return;}
    if(!this.panel.hidden&&session===this.session){await this.close();return;}
    if(session!==this.session){if(!await this.canDiscard())return;this.generation++;this.session=session;this.document=null;this.directory=null;this.area.value='';this.area.disabled=true;this.refreshDirty();}
    this.title.textContent=label;this.title.title=label;this.panel.hidden=false;this.hooks.onVisibility(true);await this.list(this.directory?.path??'.');
  }
  async close(){if(!await this.canDiscard())return;if(this.document){this.area.value=this.document.original;this.refreshDirty();}this.panel.hidden=true;this.hooks.onVisibility(false);}
  async beforeSessionClose(session:string){if(this.session!==session)return true;if(!await this.canDiscard())return false;this.generation++;this.document=null;this.session='';this.area.value='';this.area.disabled=true;this.panel.hidden=true;this.hooks.onVisibility(false);return true;}
  private async request<T>(request:unknown):Promise<T>{return invoke<T>('file_request',{sessionId:this.session,request});}
  private async list(path:string){
    if(this.busy||this.saving)return;this.busy=true;const generation=this.generation;this.status.textContent='Loading directory…';
    try{
      const directory=await this.request<Directory>({operation:'list',path});if(generation!==this.generation)return;
      this.directory=directory;this.path.value=directory.path;const list=this.panel.querySelector('#file-list')!;list.replaceChildren();
      directory.entries.sort((a,b)=>Number(b.directory)-Number(a.directory)||a.name.localeCompare(b.name)).forEach(entry=>{
        const button=document.createElement('button');button.className=entry.directory?'file-directory':'file-entry';button.title=entry.path;
        const name=document.createElement('span');name.textContent=(entry.directory?'\u25b8 ':'')+entry.name;button.append(name);
        if(!entry.directory){const size=document.createElement('small');size.textContent=entry.size===null?'':entry.size<1024?`${entry.size} B`:`${Math.ceil(entry.size/1024)} KB`;button.append(size);}
        button.onclick=()=>{if(entry.directory)void this.list(entry.path);else void this.open(entry.path);};list.append(button);
        if (!entry.directory) {
          button.oncontextmenu=e=>{e.preventDefault();this.contextMenu(entry,e.clientX,e.clientY);};
          button.onkeydown=e=>{if(e.key==='ContextMenu'||(e.shiftKey&&e.key==='F10')){e.preventDefault();const rect=button.getBoundingClientRect();this.contextMenu(entry,rect.left,rect.bottom);}};
          let hold:ReturnType<typeof setTimeout>;
          button.onpointerdown=e=>{if(e.pointerType==='touch')hold=setTimeout(()=>this.contextMenu(entry,e.clientX,e.clientY),600);};
          button.onpointerup=button.onpointercancel=button.onpointermove=()=>clearTimeout(hold);
        }
      });
      if(!directory.entries.length){const empty=document.createElement('p');empty.textContent='Empty directory';list.append(empty);}
      this.status.textContent=`${directory.entries.length} entries · UTF-8 text · Maximum 1 MiB`;
    }catch(e){if(generation===this.generation)this.status.textContent=String(e);}finally{this.busy=false;}
  }
  private async open(path:string,sudo=false){
    if(sudo&&!await this.hooks.confirm('Read protected file?','Use the SSH password for this connection with sudo to read this file? Protected files open read-only.'))return;
    if(this.busy)return;this.busy=true;if(!await this.canDiscard()){this.busy=false;return;}this.area.disabled=true;const generation=this.generation;this.status.textContent='Opening file…';
    try{
      const doc=await this.request<Document>({operation:sudo?'protected_read':'read',path});if(generation!==this.generation)return;
      this.document={...doc,session:this.session,original:doc.content.replace(/\r\n/g,'\n'),crlf:doc.content.includes('\r\n')&&!/(^|[^\r])\n/.test(doc.content)};
      this.area.value=this.document.original;this.area.disabled=false;this.area.readOnly=sudo;this.refreshDirty();this.area.focus();this.status.textContent='UTF-8 · '+(this.document.crlf?'CRLF':'LF')+' · Ctrl+S to save';
    }catch(e){if(generation===this.generation)this.status.textContent=String(e);}finally{this.busy=false;this.area.disabled=!this.document;}
  }
  private async download(path:string,sudo:boolean){
    if(this.busy||this.saving)return;
    if(sudo&&!await this.hooks.confirm('Download protected file?','Use the SSH password for this connection with sudo to download this file?'))return;
    this.busy=true;this.status.textContent='Downloading…';
    try{
      const result=await this.request<{data:string}>({operation:'download',path,sudo});
      const binary=atob(result.data);
      const bytes=Uint8Array.from(binary,c=>c.charCodeAt(0));
      const destination=await save({defaultPath:path.split(/[\\/]/).pop()||'download'});
      if(!destination){this.status.textContent='Download cancelled';return;}
      await writeFile(destination,bytes);
      this.status.textContent='Download saved';
    }catch(e){this.status.textContent=String(e);}finally{this.busy=false;}
  }
  private async save(){
    const doc=this.document;if(!doc||this.area.readOnly||this.saving||this.busy||!this.dirty())return;this.saving=true;this.refreshDirty();const draft=this.area.value;this.status.textContent='Saving…';
    try{
      const content=doc.crlf?draft.replace(/\n/g,'\r\n'):draft;
      const saved=await this.request<Document>({operation:'write',path:doc.path,content,revision:doc.revision});
      if(this.document===doc){doc.revision=saved.revision;doc.original=draft;this.status.textContent='Saved';}
    }catch(e){this.status.textContent=String(e);}finally{this.saving=false;this.refreshDirty();}
  }
}
