import connection from '@ohos.net.connection';
import socket from '@ohos.net.socket';
import { fileIo } from '@kit.CoreFileKit';
import { huks } from '@kit.UniversalKeystoreKit';
import { BusinessError, deviceInfo } from '@kit.BasicServicesKit';
import { common } from '@kit.AbilityKit';
import { UI } from '../common/UI';
import { StringUtil } from '../utils/StringUtil';
import { CryptoUtil } from '../utils/CryptoUtil';
import { PreferencesUtil } from '../utils/PreferencesUtil';
import { parseAddressAndPort } from '../utils/NetHelper';
import { HttpClient } from '../utils/HttpClient';
import { chooseAccess } from '../components/AccessPrompt';

interface AccessReply { status: string; launchPermit?: string; method?: string; }
interface Challenge { nonce: string; }
interface Proof {
  key: string; signature: string; name: string; password?: string; invitation?: string;
  requestApproval: boolean; directAddress: boolean;
}
interface ReadyReply { status: string; requestId: string; }
export class Grant {
  permit: string;
  cert: string;
  method: string;
  companionPort: number;
  constructor(permit: string, cert: string, method: string, companionPort: number) {
    this.companionPort = companionPort;
    this.permit = permit;
    this.cert = cert;
    this.method = method;
  }
}
function isPin(text: string): boolean { return /^[0-9A-F]{64}$/.test(text); }
async function digest(bytes: Uint8Array): Promise<string> { return CryptoUtil.bytesToHex(await CryptoUtil.sha256(bytes)).toUpperCase(); }
async function certPin(der: Uint8Array): Promise<string> {
  const pub = CryptoUtil.extractSubjectPublicKeyInfo(der);
  if (!pub) throw new Error('主机证书无法读取。');
  return await digest(pub);
}
function addressOf(host: string, port: number): socket.NetAddress {
  return { address: host, port: port, family: host.includes(':') ? 2 : 1 };
}

// A TLS record can split either the length or the payload of an access message.
export class Inbox {
  data: Uint8Array = new Uint8Array(0);
  error: boolean = false;
  wake?: () => void;
  append(part: ArrayBuffer): void {
    if (this.data.length + part.byteLength > 8200) { this.fail(); return; }
    const next = new Uint8Array(this.data.length + part.byteLength);
    next.set(this.data); next.set(new Uint8Array(part), this.data.length); this.data = next;
    this.wake?.();
  }
  fail(): void { this.error = true; this.wake?.(); }
  async take(length: number, deadline: number): Promise<Uint8Array> {
    while (this.data.length < length) {
      if (this.error || Date.now() >= deadline) throw new Error('主机授权连接已关闭或超时。');
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, Math.max(1, deadline - Date.now()));
        this.wake = () => { clearTimeout(timer); resolve(); };
      });
      this.wake = undefined;
    }
    const value = this.data.slice(0, length); this.data = this.data.slice(length); return value;
  }
  async message(deadline: number): Promise<string> {
    const head = await this.take(4, deadline);
    const len = new DataView(head.buffer).getUint32(0);
    if (!len || len > 4096) throw new Error('主机授权消息无效。');
    return StringUtil.uint8ArrayToString(await this.take(len, deadline));
  }
}

function lanAddress(text: string): number {
  const parts = text.split('.');
  if (parts.length !== 4 || parts[0] !== '192' || parts[1] !== '168') return -1;
  let value = 0;
  for (const part of parts) {
    const octet = Number(part);
    if (!Number.isInteger(octet) || octet < 0 || octet > 255 || String(octet) !== part) return -1;
    value = value * 256 + octet;
  }
  return value;
}

async function localApprovalRoute(tcp: socket.TCPSocket): Promise<boolean> {
  try {
    const local = (await tcp.getLocalAddress()).address;
    const source = lanAddress(local);
    const target = lanAddress((await tcp.getRemoteAddress()).address);
    if (source < 0 || target < 0) return false;
    for (const net of await connection.getAllNets()) {
      const properties = await connection.getConnectionProperties(net);
      for (const link of properties.linkAddresses) {
        if (link.address.address !== local || link.prefixLength <= 0 || link.prefixLength > 32) continue;
        const size = Math.pow(2, 32 - link.prefixLength);
        if (Math.floor(source / size) === Math.floor(target / size)) return true;
      }
    }
  } catch (_) { return false; }
  return false;
}

export async function connectTcp(host: string, port: number): Promise<socket.TCPSocket> {
  const tcp = socket.constructTCPSocketInstance();
  try {
    await tcp.bind({ address: host.includes(':') ? '::' : '0.0.0.0', family: host.includes(':') ? 2 : 1, port: 0 });
    await tcp.connect({ address: addressOf(host, port), timeout: 4000 });
    return tcp;
  } catch (error) { await tcp.close().catch(() => {}); throw error as Error; }
}
async function firstContact(host: string, port: number): Promise<string> {
  const tcp = await connectTcp(host, port);
  const queue = new Inbox();
  try {
    tcp.on('message', (info: socket.SocketMessageInfo) => queue.append(info.message));
    tcp.on('close', () => queue.fail()); tcp.on('error', () => queue.fail());
    await tcp.send({ data: new Uint8Array([2]).buffer });
    const pin = StringUtil.uint8ArrayToString(await queue.take(64, Date.now() + 4000));
    if (!isPin(pin)) throw new Error('主机标识无效。');
    const answer = await UI.get().getPromptAction().showDialog({
      title: '首次使用 IP 连接', message: host + '\n请与对方电脑首页核对主机标识 ' + pin.substring(0,16),
      buttons: [{ text: '取消', color: '#666666' }, { text: '标识一致', color: '#1F8AFF' }]
    });
    if (answer.index !== 1) throw new Error('已取消连接。');
    return pin;
  } finally { await tcp.close().catch(() => {}); }
}

const alias = 'PiuLinkDeviceAccessV1';
const HUKS_ITEM_NOT_EXIST = 12000011;
async function signProof(hostKey: string, nonce: string, streamPin: string): Promise<Proof> {
  const props: huks.HuksParam[] = [
    { tag: huks.HuksTag.HUKS_TAG_ALGORITHM, value: huks.HuksKeyAlg.HUKS_ALG_ECC },
    { tag: huks.HuksTag.HUKS_TAG_KEY_SIZE, value: huks.HuksKeySize.HUKS_ECC_KEY_SIZE_256 },
    { tag: huks.HuksTag.HUKS_TAG_PURPOSE, value: huks.HuksKeyPurpose.HUKS_KEY_PURPOSE_SIGN },
    { tag: huks.HuksTag.HUKS_TAG_DIGEST, value: huks.HuksKeyDigest.HUKS_DIGEST_SHA256 }
  ];
  let keyExists = false;
  try {
    keyExists = await huks.isKeyItemExist(alias, { properties: [] });
  } catch (error) {
    const keyError = error as BusinessError;
    if (keyError.code !== HUKS_ITEM_NOT_EXIST) {
      throw new Error(`检查设备密钥失败 (${keyError.code}): ${keyError.message}`);
    }
  }
  if (!keyExists) await huks.generateKeyItem(alias, { properties: props });
  const pub = (await huks.exportKeyItem(alias, { properties: [] })).outData;
  if (!pub || pub.length !== 91) throw new Error('设备公钥格式无效。');
  const session = await huks.initSession(alias, { properties: props });
  const text = 'piulink-device-access-v1\n' + hostKey + '\n' + nonce + '\n' + streamPin;
  let sig: Uint8Array | undefined = undefined;
  try { sig = (await huks.finishSession(session.handle, { properties: props, inData: StringUtil.stringToUint8Array(text) })).outData; }
  catch (error) { await huks.abortSession(session.handle, { properties: [] }).catch(() => {}); throw error as Error; }
  if (!sig || sig[0] !== 0x30) throw new Error('设备签名格式无效。');
  return { key: CryptoUtil.base64Encode(pub), signature: CryptoUtil.base64Encode(sig), name: deviceInfo.marketName || deviceInfo.productModel,
    requestApproval: false, directAddress: true };
}

export class LocalAccessInvite {
  uuid: string;
  pin: string;
  secret: string;
  hints: string[];
  constructor(uuid: string, pin: string, secret: string, hints: string[]) {
    this.uuid = uuid;
    this.pin = pin;
    this.secret = secret;
    this.hints = hints;
  }
}
export class DeviceAccess {
  private static invites: Map<string, LocalAccessInvite> = new Map();
  private static cachedGrant: Grant | null = null;
  private static cachedTarget: string = '';
  private static cachedAt: number = 0;
  static rememberGrant(uuid: string, host: string, grant: Grant): void {
    DeviceAccess.cachedGrant = grant;
    DeviceAccess.cachedTarget = uuid + '/' + host;
    DeviceAccess.cachedAt = Date.now();
  }
  static takeGrant(uuid: string, host: string): Grant | null {
    const grant = DeviceAccess.cachedGrant;
    DeviceAccess.cachedGrant = null;
    return DeviceAccess.cachedTarget === uuid + '/' + host && Date.now() - DeviceAccess.cachedAt >= 0 &&
      Date.now() - DeviceAccess.cachedAt < 25000 ? grant : null;
  }
  static parseInvite(input: string): LocalAccessInvite | null {
    const parts = /^https:\/\/[^\s\/?#@\\]+\/piulink\/join#[0-9a-f]{64}\.([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\.([A-F0-9]{64})\.([A-F0-9]{64})\.([0-9a-fA-F:.~\[\]]{0,192})$/.exec(input);
    if (!parts) return null;
    const hints = parts[4].split('~').filter((h: string) => h.length > 0);
    if (hints.length > 4) return null;
    for (const hint of hints) {
      const parsed = parseAddressAndPort(hint);
      const h = parsed.host;
      const bracketed = hint.startsWith('[');
      const explicit = bracketed || h !== hint;
      if (explicit) {
        const base = h.includes(':') ? '[' + h + ']' : h;
        if (!parsed.port || hint !== base + ':' + parsed.port) return null;
      }
      if (h.includes(':')) {
        if (!/^f[cd][0-9a-f]{2}:[0-9a-f:]+$/i.test(h)) return null;
      } else {
        const bytes = h.split('.').map((n: string) => /^\d{1,3}$/.test(n) ? Number(n) : -1);
        if (bytes.length !== 4 || bytes.some((n: number) => n < 0 || n > 255) ||
            !(bytes[0] === 10 || (bytes[0] === 192 && bytes[1] === 168) ||
              (bytes[0] === 172 && bytes[1] >= 16 && bytes[1] <= 31) ||
              (bytes[0] === 100 && bytes[1] >= 64 && bytes[1] <= 127))) return null;
      }
    }
    return new LocalAccessInvite(parts[1].toLowerCase(), parts[2], parts[3], hints);
  }
  static isPresentationLink(input: string): boolean {
    return input.length <= 2048 && /^https:\/\/[^\s\/?#@\\]+\/piulink\/web#[0-9a-f]{64}\.[0-9a-f]{64}\.present$/.test(input);
  }
  static rememberInvite(invite: LocalAccessInvite): void { DeviceAccess.invites.set(invite.uuid, invite); }

  static async enabled(uuid: string): Promise<boolean> {
    return DeviceAccess.invites.has(uuid.toLowerCase()) || !!(await PreferencesUtil.get<string>('PiuLink.AccessPin.' + uuid, ''));
  }
  static async authorize(host: string, uuid: string, knownCert: string, context: common.UIAbilityContext,
    companionPort: number = 48011): Promise<Grant> {
    if (!Number.isInteger(companionPort) || companionPort < 1 || companionPort > 65535) throw new Error('主机辅助服务端口无效。');
    const pinKey = 'PiuLink.AccessPin.' + uuid;
    const saved = await PreferencesUtil.get<string>(pinKey, '');
    const pinned = knownCert ? await certPin(CryptoUtil.base64Decode(knownCert)) : '';
    if (saved && pinned && saved !== pinned) throw new Error('主机身份已改变。');
    const invite = DeviceAccess.invites.get(uuid.toLowerCase());
    const invitationPin = invite?.pin || '';
    if (invitationPin && ((saved && saved !== invitationPin) || (pinned && pinned !== invitationPin))) throw new Error('邀请与原配对身份不符。');
    const pin = saved || pinned || invitationPin || await firstContact(host, companionPort);
    const secret = invite?.secret || '';
    const cert = fileIo.readTextSync(context.filesDir + '/client_cert.pem');
    const key = fileIo.readTextSync(context.filesDir + '/client_key.pem');
    const streamPin = await digest(CryptoUtil.pemToDer(cert));
    let password: string = '';
    let once: boolean = false;
    let proofRetried: boolean = false;
    while (true) {
      const tcp = await connectTcp(host, companionPort);
      let tls: socket.TLSSocket | undefined = undefined;
      let reply: AccessReply = { status: '' };
      try {
        const requestApproval = once || (!password && await localApprovalRoute(tcp));
        await tcp.send({ data: new Uint8Array([1]).buffer });
        tls = socket.constructTLSSocketInstance(tcp);
        const queue = new Inbox();
        tls.on('message', (info: socket.SocketMessageInfo) => queue.append(info.message));
        tls.on('close', () => queue.fail()); tls.on('error', () => queue.fail());
        await tls.connect({ address: addressOf(host, companionPort), secureOptions: { cert: cert, key: key }, skipRemoteValidation: true });
        // Self-signed Host. Check the confirmed SPKI before sending any proof or password.
        const remote = await tls.getRemoteCertificate();
        const der = remote.encodingFormat === 1 ? CryptoUtil.pemToDer(StringUtil.uint8ArrayToString(remote.data)) : remote.data;
        const encodedCert = CryptoUtil.base64Encode(der);
        if (await certPin(der) !== pin || (knownCert && encodedCert !== knownCert)) throw new Error('目标电脑身份不符。');
        const challenge = JSON.parse(await queue.message(Date.now() + 8000)) as Challenge;
        if (!challenge.nonce || !isPin(challenge.nonce)) throw new Error('主机暂未开放设备授权。');
        const proof = await signProof(pin, challenge.nonce, streamPin);
        proof.requestApproval = requestApproval; proof.directAddress = !secret;
        if (password) proof.password = password;
        if (secret) proof.invitation = CryptoUtil.base64Encode(CryptoUtil.hexToBytes(secret));
        const payload = StringUtil.stringToUint8Array(JSON.stringify(proof));
        const frame = new Uint8Array(4 + payload.length);
        if (payload.length > 4096) throw new Error('连接信息过长。');
        new DataView(frame.buffer).setUint32(0, payload.length); frame.set(payload, 4);
        await tls.send(frame.buffer);
        const waitStart = Date.now();
        try {
          reply = JSON.parse(await queue.message(waitStart + (requestApproval ? 70000 : 8000))) as AccessReply;
        } catch (error) {
          if (!requestApproval || (error as Error).message !== '主机授权连接已关闭或超时。') throw error as Error;
          reply = { status: Date.now() - waitStart >= 60000 ? 'ApprovalTimedOut' : 'ApprovalInterrupted' };
        }
        if (reply.status === 'Authorized' && reply.launchPermit && isPin(reply.launchPermit)) {
          await PreferencesUtil.put(pinKey, pin);
          DeviceAccess.invites.delete(uuid.toLowerCase());
          return new Grant(reply.launchPermit, encodedCert, reply.method || '', companionPort);
        }
      } finally {
        if (tls) await tls.close().catch(() => {}); else await tcp.close().catch(() => {});
      }
      const unanswered = reply.status === 'ApprovalTimedOut' || reply.status === 'ApprovalInterrupted';
      const proofDrift = reply.status === 'ProofRejected' && !proofRetried;
      if (proofDrift) {
        proofRetried = true;
      } else if (!unanswered && reply.status !== 'PasswordRequired' && reply.status !== 'PasswordRejected') {
        throw new Error('主机未允许本次连接。');
      }
      const prompt = unanswered ? '未收到主机授权 · '
        : reply.status === 'PasswordRejected' ? '密码不正确 · '
        : proofDrift ? '设备凭据已更新，请验证连接密码或请求电脑主人确认 · ' : '';
      const choice = await chooseAccess(prompt + host + ' · ' + pin.substring(0,16));
      if (!choice) throw new Error('已取消连接。');
      once = choice.once; password = choice.password;
    }
  }
  static async prepare(host: string, grant: Grant, context: common.UIAbilityContext): Promise<string> {
    const id = StringUtil.generateUUID();
    const urlHost = host.includes(':') ? '[' + host + ']' : host;
    const response = await HttpClient.postWithClientCert('https://' + urlHost + ':' + grant.companionPort + '/v1/displays/select',
      JSON.stringify({ exclusive: false, requestId: id, accessPermit: grant.permit }),
      context.filesDir + '/client_cert.pem', context.filesDir + '/client_key.pem',
      { pinnedCert: grant.cert, headers: { 'Content-Type': 'application/json' } });
    if (response.statusCode !== 200) throw new Error('主机未准备好本次桌面。');
    const ready = JSON.parse(response.body) as ReadyReply;
    if (ready.status !== 'ready' || !ready.requestId || ready.requestId.toLowerCase() !== id.toLowerCase()) throw new Error('桌面请求未得到主机确认。');
    return id;
  }
}
