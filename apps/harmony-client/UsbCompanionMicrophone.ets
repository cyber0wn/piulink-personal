import socket from '@ohos.net.socket';
import { fileIo } from '@kit.CoreFileKit';
import { CryptoUtil } from '../utils/CryptoUtil';
import { HttpClient } from '../utils/HttpClient';
import { StringUtil } from '../utils/StringUtil';
import { connectTcp, Inbox } from './DeviceAccess';
import { MicrophoneCapturer, MicrophoneDataCallback } from './microphone/MicrophoneCapturer';

export class MicrophoneLease {
  host: string;
  port: number;
  session: string;
  certificate: string;
  files: string;
  constructor(host: string, port: number, session: string, certificate: string, files: string) {
    this.host = host; this.port = port; this.session = session;
    this.certificate = certificate; this.files = files;
  }
}

interface InputStatus { supported: boolean; backends?: string[] }

export function usbGamepadQuery(selected: boolean, paired: boolean, modes: string): string {
  return selected && paired && modes.split(',').some((mode: string) => mode.trim() === 'ds5') ? '&gamepad=ds5' : '';
}

export function usbUpgradeDevice(text: string): string {
  const lines = text.split('\r\n');
  if (!/^HTTP\/1\.[01] 101(?: |$)/.test(lines[0])) throw new Error('主机未开启 USB/IP 麦克风，请检查驱动和当前会话。');
  const fields = new Map<string,string>();
  for (const line of lines.slice(1)) {
    if (!line) continue;
    const i = line.indexOf(':');
    if (i < 1) throw new Error('主机的麦克风回执无效。');
    const key = line.slice(0,i).trim().toLowerCase();
    if (fields.has(key)) throw new Error('主机的麦克风回执包含重复字段。');
    fields.set(key,line.slice(i+1).trim());
  }
  if (fields.get('connection')?.toLowerCase() !== 'upgrade' ||
      fields.get('upgrade') !== 'piulink-microphone-v1' || fields.get('x-piulink-microphone-backend') !== 'usbip')
    throw new Error('主机没有确认 USB/IP 麦克风。');
  const encoded = fields.get('x-piulink-input') || '';
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(encoded) || encoded.length > 1368) throw new Error('主机的录音设备名称无效。');
  const name = StringUtil.uint8ArrayToString(CryptoUtil.base64Decode(encoded));
  if (!name.trim() || name.length > 256 || /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(name)) throw new Error('主机的录音设备名称无效。');
  return name;
}

export class UsbCompanionMicrophone implements MicrophoneDataCallback {
  active: boolean = false;
  closed: boolean = false;
  status: string = '正在连接主机麦克风';
  private tls?: socket.TLSSocket;
  private tcp?: socket.TCPSocket;
  private capture?: MicrophoneCapturer;
  private inbox: Inbox = new Inbox();
  private sending: boolean = false;
  private sent: number = 0;
  private acknowledged: number = 0;
  private queued: ArrayBuffer[] = [];

  private ensureOpen(): void {
    if (this.closed) throw new Error('麦克风已关闭');
  }

  async start(lease: MicrophoneLease, permission: () => Promise<boolean>): Promise<boolean> {
    try {
      const host = lease.host.includes(':') ? '[' + lease.host + ']' : lease.host;
      const authority = host + ':' + lease.port;
      const certPath = lease.files + '/client_cert.pem', keyPath = lease.files + '/client_key.pem';
      const reply = await HttpClient.postWithClientCert('https://' + authority + '/v1/displays/input-status',
        JSON.stringify({sessionId:lease.session,action:'virtualMicrophoneUse',capabilitiesOnly:true}),
        certPath,keyPath,{pinnedCert:lease.certificate,headers:{'Content-Type':'application/json'},connectTimeout:4000,transferTimeout:5000});
      this.ensureOpen();
      if (reply.statusCode !== 200) throw new Error('当前会话无法查询主机麦克风。');
      const info = JSON.parse(reply.body) as InputStatus;
      if (!info.supported || !Array.isArray(info.backends) || !info.backends.includes('usbip'))
        throw new Error('主机未提供 USB/IP 麦克风，请检查 USB/IP 驱动。');
      if (!await permission()) throw new Error('麦克风录音权限未获准。');
      this.ensureOpen();
      const tcp = await connectTcp(lease.host,lease.port);
      if (this.closed) { await tcp.close(); this.ensureOpen(); }
      this.tcp = tcp;
      const tls = socket.constructTLSSocketInstance(tcp);
      this.tls = tls;
      tls.on('message',(info: socket.SocketMessageInfo) => this.inbox.append(info.message));
      tls.on('close',() => this.inbox.fail()); tls.on('error',() => this.inbox.fail());
      await tls.connect({address:{address:lease.host,port:lease.port,family:lease.host.includes(':') ? 2 : 1},
        secureOptions:{cert:fileIo.readTextSync(certPath),key:fileIo.readTextSync(keyPath)}, skipRemoteValidation:true,timeout:5000});
      this.ensureOpen();
      const remote = await tls.getRemoteCertificate();
      const der = remote.encodingFormat === 1 ? CryptoUtil.pemToDer(StringUtil.uint8ArrayToString(remote.data)) : remote.data;
      if (CryptoUtil.base64Encode(der) !== lease.certificate) throw new Error('主机证书与配对记录不符。');
      this.ensureOpen();
      await tls.send(StringUtil.stringToUint8Array('GET /v1/microphone HTTP/1.1\r\nHost: ' + authority +
        '\r\nConnection: Upgrade\r\nUpgrade: piulink-microphone-v1\r\nX-PiuLink-Session: ' + lease.session +
        '\r\nX-PiuLink-Microphone-Backend: usbip\r\n\r\n').buffer);
      const until = Date.now()+25000;
      let head = '';
      while (!head.endsWith('\r\n\r\n')) {
        const part = await this.inbox.take(1,until);
        if (head.length >= 8192 || (part[0] < 32 && part[0] !== 13 && part[0] !== 10) || part[0] > 126)
          throw new Error('主机的麦克风回执无效。');
        head += String.fromCharCode(part[0]);
      }
      const device = usbUpgradeDevice(head);
      this.ensureOpen();
      const capture = new MicrophoneCapturer(this,true);
      if (!await capture.start()) throw new Error('无法打开本机麦克风。');
      if (this.closed) { await capture.release(); this.ensureOpen(); }
      this.capture = capture;
      await this.readAck(1);
      this.ensureOpen();
      this.active = true; this.status = device + '（USB/IP）';
      this.monitor();
      return true;
    } catch (error) {
      if (!this.closed) this.stop((error as Error).message || '麦克风连接失败。');
      return false;
    }
  }

  onMicrophoneData(data: ArrayBuffer, length: number): void {
    if (this.closed || length !== 640 || data.byteLength !== 640 || this.queued.length >= 5 ||
        this.sent - this.acknowledged + this.queued.length >= 20) return;
    this.queued.push(data);
    if (!this.sending) this.drain();
  }

  private async drain(): Promise<void> {
    this.sending = true;
    try {
      while (!this.closed && this.tls && this.queued.length) {
        const frame = this.queued.shift();
        if (!frame) break;
        this.sent++;
        await this.tls.send(frame);
      }
    } catch (_) { this.stop('主机麦克风传输已中断。'); }
    finally { this.sending = false; }
  }

  private async readAck(frames: number): Promise<void> {
    const ack = await this.inbox.take(1, Date.now()+5000);
    if (ack[0] !== 1 || this.sent-this.acknowledged < frames) throw new Error('主机未确认收到音频。');
    this.acknowledged += frames;
  }
  private async monitor(): Promise<void> {
    try { while (!this.closed) await this.readAck(5); }
    catch (_) { if (!this.closed) this.stop('主机停止确认麦克风音频。'); }
  }

  stop(reason: string = '麦克风已关闭'): void {
    if (this.closed) return;
    this.closed = true; this.active = false; this.status = reason;
    this.inbox.fail(); this.queued = [];
    if (this.tls) this.tls.close().catch(() => {});
    else if (this.tcp) this.tcp.close().catch(() => {});
    const capture = this.capture;
    if (capture) capture.release().catch(() => {});
    this.capture = undefined;
  }
}
