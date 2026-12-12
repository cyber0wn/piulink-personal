// Run after prepare.sh. Pass the prepared checkout and DevEco's typescript.js.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const tls = require('node:tls');
const https = require('node:https');
const { once } = require('node:events');
const { execFileSync } = require('node:child_process');
const { X509Certificate, randomUUID } = require('node:crypto');
const { test, before, after } = require('node:test');
const ts = require(process.argv[3] || 'typescript');
const sourceDir = path.join(process.argv[2], 'entry/src/main/ets');
function source(file, bindings = {}) {
  const body = fs.readFileSync(path.join(sourceDir, file + '.ets'), 'utf8');
  const compiled = ts.transpileModule(body, { compilerOptions: {
    target: ts.ScriptTarget.ES2021, module: ts.ModuleKind.CommonJS
  }}).outputText;
  const module = { exports: {} };
  new Function('require', 'module', 'exports', compiled)(name => bindings[name] || {}, module, module.exports);
  return module.exports;
}
const arr = bytes => Uint8Array.from(bytes).buffer;
const CryptoUtil = {
  base64Decode: value => Uint8Array.from(Buffer.from(value, 'base64')),
  base64Encode: value => Buffer.from(value).toString('base64')
};
const StringUtil = {
  generateUUID: randomUUID,
  uint8ArrayToString: value => Buffer.from(value).toString('utf8'),
  stringToUint8Array: value => Uint8Array.from(Buffer.from(value))
};
const Logger = { info() {}, warn() {}, error() {} };
const testDir = fs.mkdtempSync(path.join(os.tmpdir(), 'piulink-harmony-device-'));
function identity(name) {
  const cert = path.join(testDir, name + '_cert.pem');
  const key = path.join(testDir, name + '_key.pem');
  execFileSync(process.env.OPENSSL || 'openssl', ['req', '-x509', '-newkey', 'rsa:2048',
    '-nodes', '-days', '1', '-subj', '/CN=' + name, '-addext', 'subjectAltName=IP:127.0.0.1',
    '-keyout', key, '-out', cert], {stdio:'ignore'});
  return { cert: fs.readFileSync(cert), key: fs.readFileSync(key) };
}
let serverCert, clientCert, leaf, server, port, fixture;
const host = '127.0.0.1';
const backendName = 'PiuLink USB Microphone';
const access = source('service/DeviceAccess', {
  '../utils/StringUtil': { StringUtil },
  '../utils/HttpClient': { HttpClient: { postWithClientCert } },
  '../utils/PreferencesUtil': { PreferencesUtil: {get: async () => ''} }
});
function postWithClientCert(url, body, cert, key, options) {
  assert.equal(options.pinnedCert, leaf);
  return new Promise((resolve,reject) => {
    const req = https.request(url, {
      method:'POST', ca:serverCert.cert, cert:fs.readFileSync(cert), key:fs.readFileSync(key),
      headers:{...options.headers, 'Content-Length':Buffer.byteLength(body)}
    }, response => {
      const chunks=[]; response.on('data', part=>chunks.push(part));
      response.on('end',()=>resolve({statusCode:response.statusCode,body:Buffer.concat(chunks).toString()}));
    });
    req.on('error',reject); req.end(body);
  });
}
const waitTurn = () => new Promise(resolve => setImmediate(resolve));
async function waitFor(fn) {
  const end = Date.now()+3000;
  while (!fn()) {
    if (Date.now()>end) throw Error('Timed out waiting for fixture');
    await new Promise(resolve=>setTimeout(resolve,5));
  }
}
function resetFixture() {
  fixture = {leases:new Set(),paths:[],auth:true,modes:'auto,ds5',paired:true,backends:['wasapi','usbip'],
    selected:'usbip',captures:0,releases:0,frames:[],bytes:Buffer.alloc(0),permission:true};
}
before(async () => {
  serverCert=identity('server'); clientCert=identity('client');
  leaf=new X509Certificate(serverCert.cert).raw.toString('base64');
  server=https.createServer({...serverCert,requestCert:true,rejectUnauthorized:true,ca:clientCert.cert},
    async (req,res) => {
      assert.equal(req.socket.authorized,true);
      const parts=[]; for await(const chunk of req) parts.push(chunk);
      const body=JSON.parse(Buffer.concat(parts));
      fixture.paths.push(req.url);
      if(req.url==='/v1/displays/select') {
        assert.equal(body.exclusive,false);
        if(fixture.auth) assert.equal(body.accessPermit,'permit-for-this-fixture');
        fixture.leases.add(body.requestId);
        res.end(JSON.stringify({status:'ready',requestId:fixture.rejectPrepare ? randomUUID() : body.requestId}));
      } else {
        assert.equal(req.url,'/v1/displays/input-status');
        assert.equal(body.action,'virtualMicrophoneUse'); assert.equal(body.capabilitiesOnly,true);
        if(!fixture.leases.has(body.sessionId)) res.statusCode=403;
        res.end(JSON.stringify({supported:true,backends:fixture.backends}));
      }
    });
  server.on('upgrade',(req,socket)=>{
    assert.equal(req.socket.authorized,true);
    assert.equal(req.url,'/v1/microphone'); assert.equal(req.headers.upgrade,'piulink-microphone-v1');
    assert.equal(req.headers['x-piulink-microphone-backend'],'usbip');
    assert(fixture.leases.has(req.headers['x-piulink-session']));
    const current=fixture;
    current.peer=socket; socket.on('error',()=>{});
    const head='HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: piulink-microphone-v1\r\n'+
      'X-PiuLink-Microphone-Backend: '+current.selected+'\r\nX-PiuLink-Input: '+Buffer.from(backendName).toString('base64')+'\r\n\r\n';
    socket.write(head.slice(0,23)); setImmediate(()=>socket.write(head.slice(23)));
    socket.on('data',part=>{
      current.bytes=Buffer.concat([current.bytes,part]);
      while(current.bytes.length>=640) {
        current.frames.push(current.bytes.subarray(0,640));current.bytes=current.bytes.subarray(640);
        if(current.frames.length%5===1 && !current.withhold) socket.write(Buffer.from([1]));
      }
    });
  });
  server.listen(0,host); await once(server,'listening'); port=server.address().port;
});
after(async()=>{
  if(server) await new Promise(resolve=>server.close(resolve));
  fs.rmSync(testDir,{recursive:true,force:true});
});
const audioConfig=source('service/microphone/MicrophoneConfig');
const audio={
  AudioSamplingRate:{SAMPLE_RATE_16000:16000,SAMPLE_RATE_48000:48000},
  AudioChannel:{CHANNEL_1:1},AudioSampleFormat:{SAMPLE_FORMAT_S16LE:'s16le'},
  AudioEncodingType:{ENCODING_TYPE_RAW:'raw'},SourceType:{SOURCE_TYPE_VOICE_COMMUNICATION:1},
  async createAudioCapturer(options) {
    fixture.captures++; fixture.format=options.streamInfo;
    return {on(name,fn) {if(name==='readData') fixture.feed=fn;},
      async start(){},async stop(){},async release(){fixture.releases++;}};
  }
};
const microphone=source('service/microphone/MicrophoneCapturer',{
  '@kit.AudioKit':{audio},'./MicrophoneConfig':audioConfig,'../../common/Logger':{Logger}
});
const bridge={
  constructTLSSocketInstance(tcp) {
    let secure;
    const handlers={};
    return {
      on(name,fn){handlers[name]=fn;},
      async connect(options) {
        secure=tls.connect({socket:tcp,key:options.secureOptions.key,cert:options.secureOptions.cert,rejectUnauthorized:false});
        secure.on('data',bytes=>handlers.message({message:arr(bytes)}));
        secure.on('error',()=>handlers.error());secure.on('close',()=>handlers.close());
        await once(secure,'secureConnect');
      },
      async getRemoteCertificate(){return {encodingFormat:0,data:fixture.replaceLeaf ? Uint8Array.of(0):secure.getPeerCertificate().raw};},
      send(data){return new Promise((resolve,reject)=>secure.write(Buffer.from(data),error=>error?reject(error):resolve()));},
      async close(){if (secure) secure.destroy(); else tcp.destroy();}
    };
  }
};
const usb=source('service/UsbCompanionMicrophone',{
  '@ohos.net.socket':{default:bridge},'@kit.CoreFileKit':{fileIo:{readTextSync:name=>fs.readFileSync(name,'utf8')}},
  '../utils/CryptoUtil':{CryptoUtil},'../utils/StringUtil':{StringUtil},'../utils/HttpClient':{HttpClient:{postWithClientCert}},
  './DeviceAccess':{Inbox:access.Inbox,async connectTcp(host,port){
    const tcp=net.connect(port,host); await once(tcp,'connect');return tcp;
  }},'./microphone/MicrophoneCapturer':microphone
});
function session() {
  const dev={
    enabled:async()=>fixture.auth,takeGrant:()=> new access.Grant('permit-for-this-fixture',leaf,'test',port),
    prepare:access.DeviceAccess.prepare
  };
  const {NvHttp}=source('service/streaming/NvHttp',{
    '../../utils/PreferencesUtil':{PreferencesUtil:{get:async()=>true}},
    '../DeviceAccess':{DeviceAccess:dev,Grant:access.Grant},'../UsbCompanionMicrophone':usb,
    '../../utils/XmlUtil':{XmlUtil:{getValue:(_,key)=>key==='sessionUrl0'?'rtsp://fixture':'1'}},
    '../../common/Logger':{Logger}
  });
  const nv=Object.create(NvHttp.prototype);
  Object.assign(nv,{address:host,context:{filesDir:testDir},serverCert:leaf,
    getServerInfo:async()=>({uniqueId:'fixture',paired:fixture.paired,gamepadModes:fixture.modes,companionPort:port}),
    buildLaunchQuery:()=>'app=1',getHttpsBaseUrl:async()=>'https://fixture',
    buildUrl:(base,verb,query)=>base+'/'+verb+'?'+query,
    doRequest:async(url,opts)=>{assert.equal(opts.useClientCert,true);fixture.lastUrl=new URL(url);return '';}
  });return nv;
}
test('launch and resume use distinct prepared leases and exact paired ds5 capability',async()=>{
  resetFixture();const nv=session();
  await nv.launchApp(1,{appId:1});
  const first=nv.microphoneLease.session;
  assert.equal(fixture.lastUrl.pathname,'/launch');assert.equal(fixture.lastUrl.searchParams.get('piulinkPrepared'),first);
  assert.equal(fixture.lastUrl.searchParams.get('gamepad'),'ds5');
  await nv.resumeApp({appId:1});
  assert.equal(fixture.lastUrl.pathname,'/resume');
  assert.notEqual(nv.microphoneLease.session,first);assert.equal(nv.microphoneLease.session,fixture.lastUrl.searchParams.get('piulinkPrepared'));
  fixture.rejectPrepare=true;await assert.rejects(nv.resumeApp({appId:1}));assert.equal(nv.microphoneLease,null);
  fixture.auth=false;fixture.modes='auto,ds5-other';await nv.resumeApp({appId:1});
  assert.equal(fixture.lastUrl.searchParams.has('gamepad'),false);assert.equal(nv.microphoneLease,null);
  fixture.paired=false;fixture.modes='auto,ds5';await nv.resumeApp({appId:1});
  assert.equal(fixture.lastUrl.searchParams.has('gamepad'),false);assert.equal(nv.microphoneLease,null);
});
test('mTLS PCM uses 16 kHz 20 ms frames, first and fifth-following ACK and release',async()=>{
  resetFixture(); const nv=session();await nv.launchApp(1,{appId:1});
  const share=new usb.UsbCompanionMicrophone();let asked=0;
  fixture.withhold=true;
  const start=share.start(nv.microphoneLease,async()=>{asked++;return true;});
  try {
    await waitFor(()=>fixture.feed); assert.equal(asked,1);
    assert.deepEqual(fixture.format,{samplingRate:16000,channels:1,sampleFormat:'s16le',encodingType:'raw'});
    const pcm=Buffer.alloc(640);
    for(let i=0;i<320;i++) pcm.writeInt16LE(Math.round(12000*Math.sin(i*Math.PI/16)),2*i);
    fixture.feed(arr(pcm.subarray(0,193)));fixture.feed(arr(pcm.subarray(193)));
    await waitFor(()=>fixture.frames.length===1);
    assert.equal(share.active,false);assert.deepEqual(fixture.frames[0],pcm);
    fixture.peer.write(Buffer.from([1]));assert.equal(await start,true);
    assert.equal(share.status,backendName+'（USB/IP）');fixture.withhold=false;
    for(let i=0;i<5;i++){fixture.feed(arr(pcm)); await waitTurn();}
    await waitFor(()=>share.acknowledged===6);
    fixture.peer.end();await waitFor(()=>share.closed);
    assert.equal(share.active,false); await waitFor(()=>fixture.releases===1);
  } finally {share.stop();fixture.peer?.destroy();}
});
test('missing backend, revoked lease, denied permission, changed pin or downgraded upgrade never open capture',async()=>{
  for(const scenario of ['backend','revoked','permission','pin','upgrade']) {
    resetFixture();const nv=session();await nv.launchApp(1,{appId:1});
    if(scenario==='backend') fixture.backends=['wasapi'];
    if(scenario==='revoked') fixture.leases.clear();
    if(scenario==='pin') fixture.replaceLeaf=true;
    if(scenario==='upgrade') fixture.selected='wasapi';
    const share=new usb.UsbCompanionMicrophone();let permission=0;
    assert.equal(await share.start(nv.microphoneLease,async()=>{permission++;return scenario!=='permission';}),false);
    assert.equal(share.closed,true);assert.equal(fixture.captures,0);
    assert.equal(permission,['backend','revoked'].includes(scenario)?0:1);
    fixture.peer?.destroy();
  }
});
test('stopping during the OS permission prompt prevents socket and recording',async()=>{
  resetFixture();const nv=session();await nv.launchApp(1,{appId:1});
  const share=new usb.UsbCompanionMicrophone();let grant;
  const pending=share.start(nv.microphoneLease,()=>new Promise(resolve=>{grant=resolve;}));
  await waitFor(()=>grant);share.stop();grant(true);
  assert.equal(await pending,false);assert.equal(fixture.peer,undefined);assert.equal(fixture.captures,0);
});
test('Foundation capture retains 48 kHz / 1920-byte frames',async()=>{
  resetFixture();const frames=[];
  const capture=new microphone.MicrophoneCapturer({onMicrophoneData:(data,length)=>frames.push(length)});
  assert(await capture.start());fixture.feed(arr(Buffer.alloc(1920)));
  assert.equal(fixture.format.samplingRate,48000);assert.deepEqual(frames,[1920]);await capture.release();
});
