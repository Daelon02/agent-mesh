// A private CryptoKey is stored by structured clone, never exported as bytes.
function keyStore() {
  return new Promise((resolve,reject) => {
    const open=indexedDB.open('mesh_device_keys',1);
    open.onupgradeneeded=()=>open.result.createObjectStore('device');
    open.onsuccess=()=>resolve(open.result);
    open.onerror=()=>reject(new Error('keys'));
  });
}
async function deviceKey(value) {
  const db=await keyStore();
  try {
    return await new Promise((resolve,reject)=>{
      const tx=db.transaction('device',value?'readwrite':'readonly');
      const store=tx.objectStore('device');
      const req=value?store.put(value,'current'):store.get('current');
      tx.oncomplete=()=>resolve(value||req.result);
      tx.onabort=()=>reject(new Error('keys'));
    });
  } finally {db.close();}
}
function b64(bytes) {
  return btoa(String.fromCharCode(...new Uint8Array(bytes))).replaceAll('+','-').replaceAll('/','_').replace(/=+$/,'');
}
function unb64(value) {
  return Uint8Array.from(atob(value.replaceAll('-','+').replaceAll('_','/')),c=>c.charCodeAt(0));
}
async function verificationCode(fp,publicBytes,ticket) {
  const hash=async data=>new Uint8Array(await crypto.subtle.digest('SHA-256',data));
  const data=new Uint8Array([...new TextEncoder().encode(fp),...publicBytes,...await hash(unb64(ticket))]);
  const digest=await hash(data);
  return String(digest.reduce((v,b)=>(v*256+b)%1000000,0)).padStart(6,'0');
}
async function enroll(ticket) {
  if (!globalThis.crypto?.subtle) {
    if (location.protocol==='https:') throw new Error('keys');
    return api('/auth/pair',{ticket});
  }
  const keys=await crypto.subtle.generateKey({name:'ECDSA',namedCurve:'P-256'},false,['sign','verify']);
  const spki=new Uint8Array(await crypto.subtle.exportKey('spki',keys.publicKey));
  const result=await api('/auth/pair',{ticket,pubkey:b64(spki)});
  const code=await verificationCode(result.fingerprint,spki,ticket);
  if (!result.bound || result.code!==code) throw new Error('keys');
  await deviceKey({key:keys.privateKey,code});
  return result;
}
async function protectedFetch(url,options={}) {
  if (signer) {
    const response=await fetch('/api/v1/auth/challenge',{method:'POST',redirect:'error',cache:'no-store'});
    if (!response.ok) return response;
    const {nonce}=await response.json();
    const payload=['mesh-v1',nonce,options.method||'GET',url].join('\n');
    const signature=await crypto.subtle.sign({name:'ECDSA',hash:'SHA-256'},signer,new TextEncoder().encode(payload));
    options.headers={...options.headers,'X-Mesh-Nonce':nonce,'X-Mesh-Signature':b64(signature)};
  }
  return fetch(url,options);
}
async function signedImage(img,item,kind) {
  const res=await protectedFetch(item.url+'/'+kind,{cache:'no-store',redirect:'error'});
  if (res.status===401) logout();
  if (!res.ok) throw new Error('image');
  const blob=await res.blob();
  if (!img.isConnected) return;
  const url=URL.createObjectURL(blob);
  const release=()=>URL.revokeObjectURL(url);
  img.addEventListener('load',release,{once:true});
  img.addEventListener('error',release,{once:true});
  img.src=url;
}
