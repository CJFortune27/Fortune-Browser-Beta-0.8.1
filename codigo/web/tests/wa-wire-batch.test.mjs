import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const bundlePath = new URL('../../../wa/wa.js', import.meta.url);
const bundle = fs.readFileSync(bundlePath, 'utf8');
const start = bundle.indexOf('var waMessageTable=[],waTextDecoder=');
const end = bundle.indexOf('var waCallbacks=', start);
assert.notEqual(start, -1, 'el bundle debe incluir el decodificador de mensajes');
assert.notEqual(end, -1, 'el bundle debe incluir los callbacks del bridge');

const sandbox = { Uint8Array, Uint32Array, Float64Array, DataView, TextDecoder, RangeError };
vm.runInNewContext(`${bundle.slice(start, end)};globalThis.decodeBatch=waDecodeMessageWireBatch;`, sandbox);

function makeBatch({ id, definitions = [], cacheSlots, timestamp = 1760000000, flags = 1, payload = [10, 1, 120] }) {
  const encoder = new TextEncoder();
  const definitionBytes = definitions.map(value => encoder.encode(value));
  const idBytes = encoder.encode(id);
  const definitionOffsets = new Uint32Array(definitions.length + 1);
  let defsLength = 0;
  for (let i = 0; i < definitionBytes.length; i++) {
    defsLength += definitionBytes[i].length;
    definitionOffsets[i + 1] = defsLength;
  }
  const records = new Float64Array(10);
  records[0] = cacheSlots.chat;
  records[1] = cacheSlots.sender;
  records[2] = 0;
  records[3] = 0;
  records[4] = idBytes.length;
  records[5] = cacheSlots.pushName;
  records[6] = timestamp;
  records[7] = 1; // fromMe
  records[8] = 0;
  records[9] = 0;
  const messageOffsets = new Uint32Array([0, payload.length]);
  const messageData = new Uint8Array(payload);
  const stringBytes = defsLength + idBytes.length;
  const total = 24 + records.byteLength + messageOffsets.byteLength + definitionOffsets.byteLength + messageData.length + stringBytes;
  const result = new Uint8Array(total);
  const header = new DataView(result.buffer, 0, 24);
  header.setUint32(0, 1, true);
  header.setUint32(4, definitions.length, true);
  header.setUint32(8, messageData.length, true);
  header.setUint32(12, stringBytes, true);
  header.setUint32(16, 10, true);
  header.setUint32(20, flags, true);
  let at = 24;
  result.set(new Uint8Array(records.buffer), at); at += records.byteLength;
  result.set(new Uint8Array(messageOffsets.buffer), at); at += messageOffsets.byteLength;
  result.set(new Uint8Array(definitionOffsets.buffer), at); at += definitionOffsets.byteLength;
  result.set(messageData, at); at += messageData.length;
  for (const bytes of definitionBytes) { result.set(bytes, at); at += bytes.length; }
  result.set(idBytes, at);
  return result;
}

test('decodifica metadatos, UTF-8 y payload de un lote de mensajes', () => {
  const first = makeBatch({
    id: 'MSG-uno',
    definitions: ['521000@s.whatsapp.net', '521000:2@s.whatsapp.net', 'María'],
    cacheSlots: { chat: 0, sender: 1, pushName: 2 },
  });
  const decoded = sandbox.decodeBatch(first);
  assert.equal(decoded.infos.length, 1);
  assert.equal(decoded.infos[0].chat, '521000@s.whatsapp.net');
  assert.equal(decoded.infos[0].sender, '521000:2@s.whatsapp.net');
  assert.equal(decoded.infos[0].pushName, 'María');
  assert.equal(decoded.infos[0].id, 'MSG-uno');
  assert.equal(decoded.infos[0].isFromMe, true);
  assert.deepEqual(Array.from(decoded.messageData), [10, 1, 120]);
  assert.deepEqual(Array.from(decoded.messageOffsets), [0, 3]);
});

test('conserva la tabla de strings entre lotes y la limpia con CLEAR_AFTER', () => {
  const first = makeBatch({
    id: 'MSG-a',
    definitions: ['chat@s.whatsapp.net', 'sender@s.whatsapp.net', 'Contacto'],
    cacheSlots: { chat: 0, sender: 1, pushName: 2 },
    flags: 1,
  });
  sandbox.decodeBatch(first);
  const second = makeBatch({
    id: 'MSG-b',
    definitions: [],
    cacheSlots: { chat: 0, sender: 1, pushName: 2 },
    flags: 2,
  });
  assert.equal(sandbox.decodeBatch(second).infos[0].chat, 'chat@s.whatsapp.net');
  assert.equal(sandbox.decodeBatch(makeBatch({
    id: 'MSG-c',
    definitions: ['nuevo@s.whatsapp.net', 'autor@s.whatsapp.net', 'Nuevo'],
    cacheSlots: { chat: 0, sender: 1, pushName: 2 },
    flags: 1,
  })).infos[0].pushName, 'Nuevo');
});

test('rechaza lotes truncados o con ancho de registro inesperado', () => {
  const bytes = makeBatch({ id: 'MSG-x', definitions: ['a', 'b', 'c'], cacheSlots: { chat: 0, sender: 1, pushName: 2 } });
  assert.throws(() => sandbox.decodeBatch(bytes.subarray(0, 10)), /incompleto/);
  const bad = bytes.slice();
  new DataView(bad.buffer).setUint32(16, 9, true);
  assert.throws(() => sandbox.decodeBatch(bad), /no compatible/);
});
