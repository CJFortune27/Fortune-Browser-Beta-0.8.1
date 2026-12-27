import {initWasmEngine,createWhatsAppClient,encodeProto,decodeMessageWireBatch,proto} from '@oxidezap/whatsapp-rust-bridge';
import qrcode from 'qrcode-generator';
const ipcSend=m=>ipc.postMessage('wa '+m), $=id=>document.getElementById(id);
const db=await new Promise((ok,no)=>{const r=indexedDB.open('fortune-wa',1);r.onupgradeneeded=()=>r.result.createObjectStore('kv');r.onsuccess=()=>ok(r.result);r.onerror=()=>no(r.error)});
const tx=(mode,fn)=>new Promise((ok,no)=>{const t=db.transaction('kv',mode),q=fn(t.objectStore('kv'));t.oncomplete=()=>ok(q?.result);t.onerror=t.onabort=()=>no(t.error)});
const K=(s,k)=>[s,k], range=(s,p='')=>IDBKeyRange.bound([s,p],[s,p+'\uffff']);
const commit=(name,state,removed,added,wipe)=>tx('readwrite',o=>{if(wipe)o.delete(range('mutation_mac',name+':'));for(const k of removed)o.delete(K('mutation_mac',k));for(const[k,v]of added)o.put(v,K('mutation_mac',k));o.put(state,K('sync_version',name))});
const store={
 get:async(s,k)=>(await tx('readonly',o=>o.get(K(s,k))))??null,
 set:async(s,k,v)=>{await tx('readwrite',o=>{o.put(v.slice(),K(s,k))})},
 delete:async(s,k)=>{await tx('readwrite',o=>{o.delete(K(s,k))})},
 listKeys:async(s,p)=>(await tx('readonly',o=>o.getAllKeys(range(s,p)))).map(k=>k[1]),
 commitPatch:(n,st,rm,add)=>commit(n,st,rm,add,false),
 commitSnapshot:(n,st,e)=>commit(n,st,[],e,true),
 touchTcTokenSenderTimestamp:async()=>{}, storeReceivedTcToken:async()=>{},
 capabilities:{enumerate:true}};
let gen=0,handle,client;const waits=new Map();let seq=0;
window.waNet={open:g=>g==gen&&handle.onConnected(),data:(g,d)=>g==gen&&handle.onData(new Uint8Array(d)),closed:g=>g==gen&&handle.onDisconnected()};
window.waHttp=(id,statusCode,body)=>{waits.get(id)?.({statusCode,body:new Uint8Array(body)});waits.delete(id)};
const transport={connect:h=>{handle=h;ipcSend('open '+ ++gen)},send:d=>ipcSend('send '+d.join(',')),disconnect:()=>ipcSend('close')};
const http={execute:(u,m,h,b)=>new Promise(ok=>{waits.set(++seq,ok);ipcSend(`http ${seq} `+JSON.stringify({u,m,h:h||{},b:b?[...b]:[]}))})};
const chats=new Map();let cur=null,timer;const dirty=new Set(),enc=new TextEncoder(),dec=new TextDecoder();
const status=t=>$('waStatus').textContent=t;
const el=(tag,cls,text)=>{const e=document.createElement(tag);e.className=cls||'';if(text!=null)e.textContent=text;return e};
const hm=t=>t?new Date(t*1000).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'}):'';
const num=v=>Number(v?.low??v)||0;
const chat=j=>chats.get(j)||chats.set(j,{name:'',msgs:[],unread:0,ts:0}).get(j);
function save(j){dirty.add(j);timer??=setTimeout(()=>{timer=null;for(const k of dirty)if(chats.has(k))store.set('ui_chats',k,enc.encode(JSON.stringify(chats.get(k))));dirty.clear()},500)}
function text(m){if(!m)return'';const w=m.ephemeralMessage?.message||m.viewOnceMessage?.message||m.documentWithCaptionMessage?.message||m;return w.conversation||w.extendedTextMessage?.text||(w.imageMessage?'📷 '+(w.imageMessage.caption||'Foto'):w.videoMessage?'🎥 Video':w.audioMessage?'🎤 Audio':w.documentMessage?'📄 '+(w.documentMessage.fileName||'Documento'):w.stickerMessage?'Sticker':w.locationMessage?'📍 Ubicación':w.liveLocationMessage?'📍 Ubicación en tiempo real':w.contactMessage?'👤 Contacto':w.contactsArrayMessage?'👥 Contactos':w.pollCreationMessage?'📊 Encuesta':w.pollUpdateMessage?'📊 Voto':w.reactionMessage?'Reacción':w.buttonsResponseMessage||w.listResponseMessage||w.templateButtonReplyMessage?'Respuesta':w.productMessage?'Producto':w.orderMessage?'Pedido':w.eventMessage?'Evento':w.groupInviteMessage?'Invitación a grupo':Object.keys(w).some(k=>k.endsWith('Message'))?'Mensaje':'')}
const KINDS={imageMessage:'image',videoMessage:'video',audioMessage:'audio',documentMessage:'document',stickerMessage:'sticker'},urls=new Map(),nodes=new Map();
const bytes=v=>typeof v==='string'?[...atob(v)].map(c=>c.charCodeAt(0)):[...(v||[])];
function media(m){const w=m?.ephemeralMessage?.message||m?.documentWithCaptionMessage?.message||m;for(const f in KINDS){const x=w?.[f];if(x?.directPath)return{k:KINDS[f],p:x.directPath,key:bytes(x.mediaKey),sha:bytes(x.fileSha256),enc:bytes(x.fileEncSha256),len:num(x.fileLength),mime:x.mimetype,name:x.fileName}}}
async function load(m){const d=m.md;status('Descargando…');try{const data=await client.downloadMedia(d.p,new Uint8Array(d.key),new Uint8Array(d.sha),new Uint8Array(d.enc),d.len,d.k);urls.set(m.id,URL.createObjectURL(new Blob([data],{type:d.mime})));status('Conectado');draw()}catch(x){status('No se pudo descargar: '+(x.message||x))}}
function view(m){const u=urls.get(m.id),k=m.md.k,key=m.id+(u?1:0);if(nodes.has(key))return nodes.get(key);let n;
 if(!u){if((k==='image'||k==='sticker')&&m.md.len<5e6&&!tried.has(m.id)){tried.add(m.id);chain=chain.then(()=>load(m))}n=el('button','','⬇ '+(m.md.name||k));n.onclick=()=>load(m)}
 else{n=el(k==='audio'?'audio':k==='video'?'video':k==='document'?'a':'img');if(k==='document'){n.href=u;n.download=m.md.name||'archivo';n.textContent='Guardar '+n.download}else{n.src=u;n.controls=true}}
 nodes.set(key,n);return n}
function markRead(){const c=chats.get(cur);if(!c||cur==='status@broadcast'||$('wa')?.hidden)return;const l=c.msgs.filter(m=>!m.me&&!m.r);if(!l.length)return;l.forEach(m=>m.r=1);c.unread=0;save(cur);
 client.readMessages(l.map(m=>({remoteJid:cur,id:m.id,...(cur.endsWith('@g.us')&&m.p?{participant:m.p}:{})}))).catch(()=>{})}
async function sendFile(f,to){if(!f||!to)return;if(f.size>16e6)return status('Máximo 16 MB');
 const k=/^image\/(jpeg|png)$/.test(f.type)?'image':f.type==='video/mp4'?'video':f.type.startsWith('audio/')?'audio':'document';status('Enviando…');
 try{const r=await client.uploadMedia(new Uint8Array(await f.arrayBuffer()),k),cap=k==='audio'?'':$('waSend').value.trim(),mime=f.type||'application/octet-stream';
  const body={url:r.url,directPath:r.directPath,mediaKey:r.mediaKey,fileSha256:r.fileSha256,fileEncSha256:r.fileEncSha256,fileLength:r.fileLength,mimetype:mime,...(cap?{caption:cap}:{}),...(k==='document'?{fileName:f.name,title:f.name}:{})};
  const id=await client.sendMessageBytes(to,encodeProto('Message',{[k+'Message']:body}));
  urls.set(id,URL.createObjectURL(f));add(to,{id,text:cap,me:true,t:Date.now()/1000,st:1,md:{k,p:r.directPath,key:[...r.mediaKey],sha:[...r.fileSha256],enc:[...r.fileEncSha256],len:r.fileLength,mime,name:f.name}});
  $('waSend').value='';status('Conectado');draw();bottom()}catch(x){status('No se envió: '+(x.message||x))}}
$('waClip').onclick=()=>$('waFile').click();$('waFile').onchange=e=>{sendFile(e.target.files[0],cur);e.target.value=''};
let rec;
$('waMic').onclick=async()=>{if(rec){rec.stop();return}try{const s=await navigator.mediaDevices.getUserMedia({audio:true}),to=cur,parts=[],type=MediaRecorder.isTypeSupported('audio/mp4')?'audio/mp4':'audio/webm';
 rec=new MediaRecorder(s,{mimeType:type});rec.ondataavailable=e=>parts.push(e.data);rec.onstop=()=>{s.getTracks().forEach(t=>t.stop());rec=null;$('waMic').textContent='🎤';sendFile(new File(parts,'audio.'+type.slice(6),{type}),to)};rec.start();$('waMic').textContent='⏹'}catch(x){status('Micrófono: '+x.message)}};
function add(j,m){const c=chat(j);if(c.msgs.some(x=>x.id===m.id))return false;c.msgs.push(m);c.msgs.sort((a,b)=>a.t-b.t);if(c.msgs.length>100)c.msgs.shift();c.ts=Math.max(c.ts,m.t);save(j);return true}
const names={},alias={},pics=new Map(),tried=new Set();let online=false,chain=Promise.resolve();
const canon=j=>alias[j]||j;
const title=j=>j==='status@broadcast'?'Estados':names[j]||chats.get(j)?.name||(j.endsWith('@s.whatsapp.net')?'+'+j.split('@')[0]:'Contacto');
function setName(j,n){if(!n||names[j]===n)return;names[j]=n;store.set('ui_names',j,enc.encode(n))}
function link(l,p){l=String(l||'');p=String(p||'');if(!l.endsWith('@lid')||!p.endsWith('@s.whatsapp.net')||alias[l]===p)return;alias[l]=p;store.set('ui_alias',l,enc.encode(p));
 const o=chats.get(l);if(o){o.msgs.forEach(m=>add(p,m));chat(p).unread+=o.unread;chats.delete(l);store.delete('ui_chats',l);if(cur===l)cur=p}if(names[l]&&!names[p])setName(p,names[l])}
function avatar(j,fetch){const i=el('i','',title(j)[0]?.toUpperCase()),u=pics.get(j);
 if(u){const im=el('img');im.src=u;i.replaceChildren(im)}
 else if(fetch&&online&&!pics.has(j)&&j!=='status@broadcast'){pics.set(j,'');chain=chain.then(()=>client.profilePictureUrl(j,'preview')).then(r=>{if(r?.url){pics.set(j,r.url);draw()}}).catch(()=>{})}
 return i}
function draw(){
 const q=$('waFind').value.toLowerCase();
 const all=[...chats,...Object.keys(names).filter(k=>canon(k)===k&&(k.endsWith('@s.whatsapp.net')||k.endsWith('@lid'))&&!chats.has(k)).map(k=>[k,{msgs:[],ts:0,unread:0}])];
 const rows=all.filter(([j])=>(title(j)+j).toLowerCase().includes(q)).sort((a,b)=>b[1].ts-a[1].ts||title(a[0]).localeCompare(title(b[0]))).slice(0,200).map(([j,c],ix)=>{const b=el('button'),mid=el('span');mid.append(el('b','',title(j)),el('small','',c.msgs.at(-1)?.text||''));b.append(avatar(j,ix<30),mid,el('small','',hm(c.ts)));if(c.unread)b.append(el('em','',c.unread));b.onclick=()=>open(j);return b});
 const n=q.replace(/\D/g,'');if(n.length>=8&&!rows.length){const b=el('button','','Escribir a +'+n);b.onclick=()=>open(n+'@s.whatsapp.net');rows.push(b)}
 if(!rows.length&&!q)rows.push(el('p','','Aún no han llegado chats. Si no aparecen en unos minutos, pulsa ⟳ para volver a vincular.'));
 $('waChats').replaceChildren(...rows);
 const c=chats.get(cur);$('waBox').classList.toggle('chatting',!!c);$('waName').textContent=c?title(cur):'WhatsApp';
 const messages=(c?.msgs||[]).map(m=>{const p=el('p',m.me?'me':'',m.md?m.text.replace(/(📷|🎥|🎤|📄)? ?(Foto|Video|Audio|Sticker)$/u,''):m.text);if(m.md)p.prepend(view(m));p.append(el('small',m.st===3?'read':'',' '+hm(m.t)+(m.me?(m.st>1?' ✓✓':' ✓'):'')));return p});if(c&&!messages.length)messages.push(el('div','wa-empty','Todavía no hay mensajes en esta conversación.'));$('waLog').replaceChildren(...messages);
 $('waBadge').textContent=[...chats.values()].reduce((a,c)=>a+c.unread,0)||'';
}
const bottom=()=>{$('waLog').scrollTop=1e9};
function open(j){chat(j).unread=0;cur=j;save(j);markRead();draw();bottom();$('waSend').focus()}
$('waRelink').onclick=async()=>{if(!confirm('Se borrará la sesión y el historial de este navegador y saldrá un QR nuevo.'))return;
 status('Desvinculando…');await Promise.race([client.logout().catch(()=>{}),new Promise(r=>setTimeout(r,5000))]);await tx('readwrite',o=>{o.clear()});linked(true);location.reload()};
$('waBack').onclick=()=>{cur=null;draw()};$('waFind').oninput=draw;
const linked=v=>{try{v?localStorage.waLinked=1:localStorage.removeItem('waLinked')}catch{}};
function onEvent(e,deferDraw=false){
 const d=e.data;
 if(e.type==='qr'){$('waBox').classList.add('qr-mode');const q=qrcode(0,'L');q.addData(d.code);q.make();$('waQr').src=q.createDataURL(4,8);status('Escanea desde Dispositivos vinculados')}
 else if(e.type==='connected'){online=true;linked(true);$('waBox').classList.remove('qr-mode');$('waQr').removeAttribute('src');status('Conectado');client?.groupFetchAllParticipating().then(g=>{for(const[j,v]of Object.entries(g)){chat(j);setName(j,v.subject)}draw()}).catch(()=>{})}
 else if(e.type==='disconnected'){online=false;status('Reconectando…')}
 else if(e.type==='logged_out'){linked(false);status('Sesión cerrada');chats.clear();cur=null;tx('readwrite',o=>{o.clear()})}
 else if(e.type==='contact_update'){const a=d.action||{},j=String(d.jid);link(a.lidJid,j);link(j,a.pnJid);setName(canon(j),a.fullName||a.firstName)}
 else if(e.type==='history_sync'){status('Sincronizando chats… '+(d.progress!=null?d.progress+'%':''));
  for(const v of d.conversations||[]){const rawId=String(v.id||''),pn=String(v.pnJid||v.newJid||(rawId.endsWith('@s.whatsapp.net')?rawId:'')),lid=String(v.lidJid||v.oldJid||(rawId.endsWith('@lid')?rawId:''));link(lid,pn);link(v.id,pn);link(v.oldJid,v.newJid);const raw=String(v.id||pn||lid||'');if(!raw)continue;const j=canon(raw),c=chat(j);if(!names[j])setName(j,v.name||v.displayName||v.subject);c.unread=Number(v.unreadCount||0)||c.unread;c.ts=Math.max(c.ts,num(v.conversationTimestamp??v.lastMsgTimestamp));
   for(const h of(v.messages||[]).slice(-50)){const w=h.message,t=text(w?.message);if(t)add(j,{id:w.key.id,text:t,me:!!w.key.fromMe,t:num(w.messageTimestamp),st:2,md:media(w.message),p:w.key.participant,r:1})}save(j)}
  for(const p of d.pushnames||[]){const j=canon(String(p.id||''));if(j&&!names[j])setName(j,p.pushname)}
  for(const p of d.phoneNumberToLidMappings||[]){link(p.lidJid,p.pnJid)}
  for(const p of d.inlineContacts||[]){const pn=String(p.pnJid||''),lid=String(p.lidJid||'');link(lid,pn);const j=canon(pn||lid);if(j)setName(j,p.fullName||p.firstName||p.username)}
  if(d.isFinalBatch)status('Sincronización inicial completada');}
 else if(e.type==='message'){const i=d.info,s=i.source,me=s.is_from_me;if(s.is_group)link(String(s.sender),s.sender_alt);else link(String(s.chat),me?s.recipient_alt:s.sender_alt);
  const j=canon(String(s.chat)),p=canon(String(s.sender||'')),t=text(d.message),st=j==='status@broadcast';if(!t)return;
  const who=(s.is_group||st)&&!me?(names[p]||i.push_name||'')+': ':'';
  if(add(j,{id:i.id,text:who+t,me,t:i.timestamp,st:1,md:media(d.message),p:String(s.sender)})&&!me){const c=chat(j);if(!s.is_group&&!st&&i.push_name)c.name=i.push_name;
   if(j!==cur||$('wa')?.hidden){c.unread++;if(!st&&globalThis.Notification?.permission==='granted')new Notification(title(j),{body:who+t})}else markRead()}}
 else if(e.type==='receipt'){const k=JSON.stringify(d.type),st=/Read/.test(k)?3:/Deliver/.test(k)?2:0,j=canon(String(d.source.chat));if(!st||!chats.has(j))return;for(const m of chats.get(j).msgs)if(m.me&&d.message_ids.includes(m.id))m.st=Math.max(m.st||1,st);save(j)}
 else return;
 if(!deferDraw){draw();if(e.type==='message')bottom()}
}
window.waEvent=onEvent;
function onMessageBatch(batch){
 try{const decoded=decodeMessageWireBatch(batch);for(let i=0;i<decoded.infos.length;i++){const info=decoded.infos[i],message=proto.Message.decode(decoded.messageData.subarray(decoded.messageOffsets[i],decoded.messageOffsets[i+1]));onEvent({type:'message',data:{info:{id:info.id,timestamp:info.timestamp,push_name:info.pushName,source:{chat:info.chat,sender:info.sender,sender_alt:info.senderAlt,recipient_alt:info.recipientAlt,is_from_me:info.isFromMe,is_group:info.isGroup}},message}},true)}if(decoded.infos.length){draw();bottom()}}catch(error){status('Error al procesar mensajes: '+(error?.message||error));console.error('Fortune WhatsApp: no se pudo decodificar un lote de mensajes',error)}
}
function onHistorySyncBatch(batch){
 try{const offsets=batch.conversationOffsets||new Uint32Array([0]),data=batch.conversationData||new Uint8Array(),conversations=[];for(let i=0;i<offsets.length-1;i++)conversations.push(proto.Conversation.decode(data.subarray(offsets[i],offsets[i+1])));const remainder=batch.remainderData?.byteLength?proto.HistorySync.decode(batch.remainderData):{};onEvent({type:'history_sync',data:{...remainder,conversations,progress:batch.progress??remainder.progress,syncType:batch.syncType,isFinalBatch:!!batch.isFinalBatch}});}
 catch(error){status('Error al sincronizar historial: '+(error?.message||error));console.error('Fortune WhatsApp: no se pudo decodificar un lote de historial',error)}
}
$('waSend').onkeydown=async ev=>{const t=ev.target.value.trim();if(ev.key!=='Enter'||!t||!cur)return;ev.target.value='';
 try{const id=await client.sendMessageBytes(cur,encodeProto('Message',{conversation:t}));add(cur,{id,text:t,me:true,t:Date.now()/1000,st:1});draw();bottom()}catch(x){ev.target.value=t;status('No se envió: '+x.message)}};
for(const[s,o]of[['ui_names',names],['ui_alias',alias]])for(const k of await store.listKeys(s))o[k]=dec.decode(await store.get(s,k));
for(const k of await store.listKeys('ui_chats'))chats.set(k,JSON.parse(dec.decode(await store.get('ui_chats',k))));
draw();
initWasmEngine();delete globalThis.__wasm;
status('Conectando…');
client=await createWhatsAppClient(transport,http,{onEvent,onMessageBatch,onHistorySyncBatch},store,null,null,null,null,{presencePolicy:'manual'});
client.run();
