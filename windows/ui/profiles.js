// A profile belongs to one WebSocket endpoint and one canonical account name.
// Only the wrapped token and a non-exportable origin-bound key are persisted.
const Profiles = (() => {
  let database;
  function db() {
    return database ||= new Promise((resolve, reject) => {
      const open = indexedDB.open("privatechat-profiles", 1);
      open.onupgradeneeded = () => open.result.createObjectStore("profiles", {keyPath:"id"});
      open.onsuccess = () => resolve(open.result);
      open.onerror = () => reject(open.error || Error("No se pudo abrir el almacenamiento de perfiles."));
      open.onblocked = () => reject(Error("El almacenamiento de perfiles está bloqueado por otra ventana."));
    }).catch(error => { database = null; throw error; });
  }
  function key(address, username) { return JSON.stringify([new URL(address).href, username.toLowerCase()]); }
  async function transact(mode, operation) {
    const database = await db();
    return new Promise((resolve,reject) => {
      const tx = database.transaction("profiles",mode);
      const result = operation(tx.objectStore("profiles"));
      tx.oncomplete = () => resolve(result?.result);
      tx.onerror = () => reject(tx.error || Error("No se pudo guardar el perfil."));
      tx.onabort = () => reject(tx.error || Error("No se pudo guardar el perfil."));
    });
  }
  async function save({address,username,token,revision}) {
    const id = key(address,username), iv = crypto.getRandomValues(new Uint8Array(12));
    const secret = await crypto.subtle.generateKey({name:"AES-GCM",length:256},false,["encrypt","decrypt"]);
    const cipher = await crypto.subtle.encrypt({name:"AES-GCM",iv,additionalData:new TextEncoder().encode(id)},secret,new TextEncoder().encode(token));
    await transact("readwrite", store => store.put({id,address,username,revision,iv,secret,cipher}));
  }
  async function token(record) {
    if (!record.cipher) return;
    const plain = await crypto.subtle.decrypt({name:"AES-GCM",iv:record.iv,additionalData:new TextEncoder().encode(record.id)},record.secret,record.cipher);
    return new TextDecoder().decode(plain);
  }
  async function forget({address,username,revision}) {
    await transact("readwrite",store => {
      const query = store.get(key(address,username));
      query.onsuccess = () => {
        const record = query.result;
        if (record && record.revision === revision) store.put({id:record.id,address:record.address,username:record.username});
      };
    });
  }
  return {save,token,forget,list:()=>transact("readonly",store=>store.getAll())};
})();
