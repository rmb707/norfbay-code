// What a site keeps in its databases (`indexedDB`), as text that another browser can make them from again.
// Runs in a page of that site which NB Code answers itself.
self.databases = (() => {
  const MOST = 64 * 1024 * 1024;
  const VIEWS = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array, DataView];
  const answer = (asked) => new Promise((done, fails) => {
    asked.onsuccess = () => done(asked.result);
    asked.onerror = () => fails(asked.error);
    asked.onblocked = () => fails(new Error("a database that is in use"));
  });
  const over = (transaction) => new Promise((done, fails) => {
    transaction.oncomplete = done;
    transaction.onabort = transaction.onerror = () => fails(transaction.error);
  });
  const toText = (bytes) => {
    let text = "";
    for (let at = 0; at < bytes.length; at += 32768) text += String.fromCharCode(...bytes.subarray(at, at + 32768));
    return btoa(text);
  };
  const toBytes = (text) => Uint8Array.from(atob(text), (one) => one.charCodeAt(0));

  /** JSON has no word for most of what a database takes. Those become `[what, …]`, and one that comes again its number. */
  function packs() {
    const seen = new Map();
    let size = 0;
    const adds = (text) => {
      if ((size += text.length) > MOST) throw new Error("more than NB Code can copy");
      return text;
    };
    return async function pack(value) {
      if (typeof value === "string") return adds(value);
      if (value === null || typeof value === "boolean") return value;
      if (value === undefined) return ["undefined"];
      if (typeof value === "bigint") return ["bigint", String(value)];
      if (typeof value === "number") return Number.isFinite(value) && !Object.is(value, -0) ? value : ["number", Object.is(value, -0) ? "-0" : String(value)];
      if (seen.has(value)) return ["again", seen.get(value)];
      seen.set(value, seen.size);
      const all = async (values) => { const packed = []; for (const one of values) packed.push(await pack(one)); return packed; };
      const pairs = async (entries) => { const packed = []; for (const [name, one] of entries) packed.push([await pack(name), await pack(one)]); return packed; };
      if (Array.isArray(value)) return ["array", value.length, await pairs(Object.entries(value))];
      const kind = Object.prototype.toString.call(value).slice(8, -1);
      if (value instanceof Date) return ["date", Number.isNaN(+value) ? null : +value];
      if (value instanceof RegExp) return ["pattern", value.source, value.flags];
      if (value instanceof Map) return ["map", await pairs(value)];
      if (value instanceof Set) return ["set", await all(value)];
      if (value instanceof ArrayBuffer) return ["bytes", adds(toText(new Uint8Array(value)))];
      if (ArrayBuffer.isView(value)) return ["view", kind, await pack(value.buffer), value.byteOffset, value.length ?? value.byteLength];
      if (value instanceof Blob) {
        const about = value instanceof File ? { name: value.name, lastModified: value.lastModified } : null;
        return ["file", value.type, about, adds(toText(new Uint8Array(await value.arrayBuffer())))];
      }
      if (kind === "Object") return ["object", await pairs(Object.entries(value))];
      throw new Error(kind === "CryptoKey" ? "a key that can't be copied" : `something that can't be copied (${kind})`);
    };
  }

  function unpacks() {
    const seen = [];
    return function unpack(packed) {
      if (!Array.isArray(packed)) return packed;
      const [what, one, two, three, four] = packed;
      if (what === "undefined") return undefined;
      if (what === "bigint") return BigInt(one);
      if (what === "number") return Number(one);
      if (what === "again") return seen[one];
      const at = seen.push(null) - 1, is = (made) => (seen[at] = made);
      if (what === "date") return is(new Date(one ?? NaN));
      if (what === "pattern") return is(new RegExp(one, two));
      if (what === "bytes") return is(toBytes(one).buffer);
      if (what === "view") return is(new (VIEWS.find((view) => view.name === one))(unpack(two), three, four));
      if (what === "file") return is(two ? new File([toBytes(three)], two.name, { type: one, lastModified: two.lastModified }) : new Blob([toBytes(three)], { type: one }));
      if (what === "map") { const made = is(new Map()); for (const [name, value] of one) made.set(unpack(name), unpack(value)); return made; }
      if (what === "set") { const made = is(new Set()); for (const value of one) made.add(unpack(value)); return made; }
      const made = is(what === "array" ? new Array(one) : {});
      for (const [name, value] of what === "array" ? two : one) Object.defineProperty(made, name, { value: unpack(value), enumerable: true, configurable: true, writable: true });
      return made;
    };
  }

  async function read() {
    const pack = packs(), found = [];
    const listed = (await indexedDB.databases()).sort((a, b) => (a.name < b.name ? -1 : 1));
    for (const { name } of listed) {
      const database = await answer(indexedDB.open(name));
      const names = [...database.objectStoreNames], stores = [];
      if (names.length) {
        const transaction = database.transaction(names, "readonly");
        // All is asked for at once, because the transaction ends when nothing is.
        await Promise.all(names.map(async (name) => {
          const store = transaction.objectStore(name), indexes = [...store.indexNames].map((name) => store.index(name));
          const about = {
            name, keyPath: store.keyPath, autoIncrement: store.autoIncrement,
            indexes: indexes.map(({ name, keyPath, unique, multiEntry }) => ({ name, keyPath, unique, multiEntry })),
          };
          const [keys, values] = await Promise.all([answer(store.getAllKeys()), answer(store.getAll())]);
          stores[names.indexOf(name)] = { ...about, records: keys.map((key, nth) => [key, values[nth]]) };
        }));
      }
      const { version } = database;
      database.close();
      for (const store of stores) for (const record of store.records) for (const part of [0, 1]) record[part] = await pack(record[part]);
      found.push({ name, version, stores });
    }
    return JSON.stringify(found);
  }

  /** What was there before is older. Returns whether everything is there afterwards. */
  async function write(text) {
    const unpack = unpacks();
    for (const { name } of await indexedDB.databases()) await answer(indexedDB.deleteDatabase(name));
    for (const { name, version, stores } of JSON.parse(text)) {
      const asked = indexedDB.open(name, version);
      asked.onupgradeneeded = () => {
        for (const { name, keyPath, autoIncrement, indexes } of stores) {
          const store = asked.result.createObjectStore(name, { keyPath, autoIncrement });
          for (const { name, keyPath, unique, multiEntry } of indexes) store.createIndex(name, keyPath, { unique, multiEntry });
        }
      };
      const database = await answer(asked);
      if (stores.length) {
        const transaction = database.transaction(stores.map(({ name }) => name), "readwrite"), done = over(transaction);
        for (const { name, keyPath, records } of stores) {
          const store = transaction.objectStore(name);
          for (const [key, value] of records) {
            const [at, one] = [unpack(key), unpack(value)];
            keyPath === null ? store.put(one, at) : store.put(one);
          }
        }
        await done;
      }
      database.close();
    }
    return (await read()) === text;
  }

  return { read, write };
})();
