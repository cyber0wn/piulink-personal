"use strict";
(() => {
  const el = id => document.getElementById(id);
  const match = /^#([0-9a-f]{64})\.([0-9a-f]{64})(\.present)?$/.exec(location.hash);
  const presentation = Boolean(match?.[3]);
  history.replaceState(null, "", location.pathname);
  const status = message => { el("status").textContent = message; };
  const bytes = hex => Uint8Array.from(hex.match(/../g), x => parseInt(x, 16));
  const hex = data => Array.from(new Uint8Array(data), x => x.toString(16).padStart(2, "0")).join("");
  const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
  let pc, channel, stopped = false, frame, pendingImage = null, decoding = false;
  let cancelOffer, pendingRelease;
  let grant = "", requestPending = false, voiceSender, microphone, callGeneration = 0;
  let lastChat = -Infinity;
  const screen = el("screen");
  function selectControl(token, pending = false) {
    if (grant !== token) pendingRelease = undefined;
    grant = token; requestPending = pending;
    el("textForm").hidden = !grant;
    el("requestControl").hidden = !!grant;
    el("requestControl").disabled = requestPending;
    el("modeStatus").textContent = grant ? "已获得控制" : pending ? "等待主机授权控制" : "仅观看";
    screen.toggleAttribute("data-view", !grant);
    screen.setAttribute("aria-label", grant ? "远程桌面，点击后使用键盘和鼠标" : "演示画面，仅观看");
  }
  if (presentation) {
    el("lobbyTitle").textContent = "加入远程演示";
    el("lobbyDetail").textContent = "请与演示者核对确认码。加入后可观看屏幕、通话和聊天，也可以单独申请控制权。";
    el("sessionTitle").textContent = "PiuLink · 远程演示";
    for (const id of ["chat", "voice", "modeStatus"]) el(id).hidden = false;
    selectControl("");
  }
  function send(data) {
    if (channel?.readyState !== "open" || channel.bufferedAmount >= 65536) return false;
    channel.send(JSON.stringify(data));
    return true;
  }
  function sendInput(data) {
    if (presentation && !grant) return false;
    if (pendingRelease && !flushRelease()) return false;
    if (send(presentation ? {...data, grant} : data)) return true;
    if (channel?.readyState === "open" && ["keyup", "up", "release"].includes(data.type)) {
      pendingRelease = presentation ? {type:"release", grant} : {type:"release"};
    }
    return false;
  }
  function flushRelease() {
    if (!pendingRelease || !send(pendingRelease)) return false;
    pendingRelease = undefined;
    return true;
  }
  function leaveCall() {
    callGeneration++;
    microphone?.stop(); microphone = null;
    voiceSender?.replaceTrack(null).catch(() => {});
    el("callAudio").pause();
    el("voice").textContent = "加入通话";
  }
  function addChat(author, text) {
    const list = el("messages"), row = document.createElement("li");
    row.textContent = author + " · " + text;
    list.append(row);
    if (list.children.length > 100) list.firstElementChild.remove();
    list.scrollTop = list.scrollHeight;
  }
  function end(message) {
    if (stopped) return;
    sendInput({type:"release"});
    stopped = true;
    cancelOffer?.();
    cancelOffer = undefined;
    if (presentation) leaveCall();
    pc?.close(); frame = null; pendingImage = null;
    screen.width = 1; el("session").hidden = true; el("lobby").hidden = false;
    el("cancelConnect").hidden = true;
    el("code").textContent = ""; status(message);
  }
  async function receive(event) {
    if (stopped) return;
    if (typeof event.data === "string") {
      const head = JSON.parse(event.data);
      if (presentation && head.kind === "chat" && typeof head.value === "string") {
        addChat("主机", head.value); return;
      }
      if (presentation && head.kind === "control" && (head.value === "" || /^[a-f0-9]{32}$/.test(head.value))) {
        selectControl(head.value); return;
      }
      if (!Number.isInteger(head.size) || head.size < 1 || head.size > 524288) throw Error("画面数据无效。");
      frame = {size:head.size, received:0, parts:[]}; return;
    }
    if (!frame || event.data.byteLength > 16384) throw Error("画面数据无效。");
    frame.received += event.data.byteLength;
    if (frame.received > frame.size) throw Error("画面数据无效。");
    frame.parts.push(event.data);
    if (frame.received !== frame.size) return;
    pendingImage = new Blob(frame.parts, {type:"image/jpeg"}); frame = null;
    if (decoding) return;
    decoding = true;
    try {
      while (!stopped && pendingImage) {
        const next = pendingImage;
        pendingImage = null;
        const image = await createImageBitmap(next);
        try {
          if (stopped) return;
          if (screen.width !== image.width || screen.height !== image.height) { screen.width=image.width; screen.height=image.height; }
          screen.getContext("2d").drawImage(image, 0, 0);
          if (el("session").hidden) { el("lobby").hidden=true; el("session").hidden=false; screen.focus(); }
        } finally { image.close(); }
      }
    } finally { decoding = false; }
  }
  async function connect() {
    el("connect").disabled = true;
    el("cancelConnect").hidden = false;
    status("WebRTC 直连 · 正在准备安全连接…");
    const [_, room, secret, suffix = ""] = match, id = hex(crypto.getRandomValues(new Uint8Array(32)));
    const key = await crypto.subtle.importKey("raw", bytes(secret), {name:"HMAC",hash:"SHA-256"}, false, ["sign","verify"]);
    if (stopped) return;
    const payload = (role,sdp) => new TextEncoder().encode("piulink-web-1\n"+role+suffix+"\n"+id+"\n"+sdp);
    async function signal(body) {
      const res=await fetch("./web/v1/connect",{method:"POST",cache:"no-store",redirect:"error",referrerPolicy:"no-referrer",
        headers:{"Authorization":"Bearer "+room,"Content-Type":"application/json"},body:JSON.stringify(body),signal:AbortSignal.timeout(8000)});
      if (!res.ok) throw Error(res.status===404?"邀请已关闭或过期，请向 Host 索取新链接。":res.status===409?"该邀请已有请求，请让 Host 重新开启网页访问。":"打洞服务暂不可用。");
      return res.json();
    }
    const stunHost = location.origin === "https://atipiu.org:8443" ? "172.245.182.117" : location.hostname;
    pc = new RTCPeerConnection({iceServers:[{urls:"stun:"+stunHost+":3478"}]});
    if (presentation) {
      voiceSender = pc.addTransceiver("audio", {direction:"sendrecv"}).sender;
      pc.ontrack = event => {
        if (event.track.kind === "audio") el("callAudio").srcObject = new MediaStream([event.track]);
        if (microphone) el("callAudio").play().catch(() => {});
      };
    }
    channel=pc.createDataChannel("desktop",{ordered:true}); channel.binaryType="arraybuffer";
    channel.bufferedAmountLowThreshold = 32768;
    channel.onbufferedamountlow = flushRelease;
    channel.onopen=()=>{if(!stopped && el("session").hidden) status("WebRTC 直连 · 已连接，正在等待首帧…");};
    channel.onmessage=e=>receive(e).catch(()=>end("接收到无效画面，请重新连接。"));
    channel.onclose=()=>end("网页访问已结束，请向 Host 索取新链接。");
    pc.onconnectionstatechange=()=>{
      if (pc.connectionState==="failed") end("没有建立可用的直连路径。");
      if (presentation && pc.connectionState==="disconnected") selectControl("");
    };
    status("WebRTC 直连 · 正在收集候选地址…");
    const offer = await pc.createOffer();
    if (stopped) return;
    await pc.setLocalDescription(offer);
    const gather=Date.now()+5500;
    while (!stopped && pc.iceGatheringState!=="complete" && Date.now()<gather) await pause(100);
    if (stopped) return;
    const sdp=pc.localDescription.sdp, mac=hex(await crypto.subtle.sign("HMAC",key,payload("offer",sdp)));
    if (stopped) return;
    status("WebRTC 直连 · 正在向主机提交连接请求…");
    const cancelRequest = () => fetch("./web/v1/connect", {method:"POST", cache:"no-store", redirect:"error",
      referrerPolicy:"no-referrer", keepalive:true, headers:{"Authorization":"Bearer "+room,"Content-Type":"application/json"},
      body:JSON.stringify({action:"cancel",id})}).catch(()=>{});
    cancelOffer = cancelRequest;
    let response=await signal({action:"offer",id,description:{sdp,mac}});
    if (stopped) { cancelRequest(); return; }
    el("code").textContent=id.slice(0,6).toUpperCase();
    status(presentation ? "等待主机核对确认码并允许观看…" : "等待 Host 确认此码并允许键鼠控制…");
    const deadline=Date.now()+65000;
    while (!stopped && response.action==="waiting" && Date.now()<deadline) {
      await pause(900);
      if (!stopped) response=await signal({action:"poll",id});
    }
    if (stopped) return;
    if (response.action==="reject") throw Error("Host 已拒绝或取消本次请求。");
    if (response.id!==id || response.action!=="answer") throw Error("等待确认超时，请让 Host 重新生成邀请。");
    cancelOffer = undefined;
    const answer=response.description;
    if (!/^[a-f0-9]{64}$/.test(answer.mac) || !await crypto.subtle.verify("HMAC",key,bytes(answer.mac),payload("answer",answer.sdp)))
      throw Error("Host 身份校验失败。");
    if (stopped) return;
    status("WebRTC 直连 · 主机已允许，正在协商传输…");
    await pc.setRemoteDescription({type:"answer",sdp:answer.sdp});
    setTimeout(()=>{if(!stopped && el("session").hidden)end("未收到桌面画面，请检查两端网络并重新生成邀请。");},22000);
  }
  function pointer(e,type) {
    if (!e.isPrimary) return;
    const r=screen.getBoundingClientRect(), clamp=n=>Math.max(0,Math.min(1,n));
    sendInput({type,x:clamp((e.clientX-r.left)/r.width),y:clamp((e.clientY-r.top)/r.height),button:e.button});
  }
  screen.onpointerdown=e=>{if(presentation&&!grant)return;e.preventDefault();screen.focus();screen.setPointerCapture(e.pointerId);pointer(e,"down");};
  screen.onpointermove=e=>pointer(e,"move");screen.onpointerup=e=>pointer(e,"up");
  screen.onpointercancel=()=>sendInput({type:"release"});screen.oncontextmenu=e=>{if(!presentation||grant)e.preventDefault();};
  screen.addEventListener("wheel",e=>{if(presentation&&!grant)return;e.preventDefault();sendInput({type:"wheel",delta:Math.sign(-e.deltaY)});},{passive:false});
  for(const type of ["keydown","keyup"]) screen.addEventListener(type,e=>{
    if((presentation&&!grant)||e.isComposing||e.key==="Process")return; e.preventDefault();sendInput({type,code:e.code});
  });
  screen.onblur=()=>sendInput({type:"release"});window.addEventListener("blur",()=>sendInput({type:"release"}));
  el("textForm").onsubmit=e=>{
    e.preventDefault();
    const input=el("text");
    if (input.value && sendInput({type:"text",text:input.value})) {
      input.value="";
      screen.focus();
    }
  };
  el("requestControl").onclick=()=>{if (!grant && !requestPending && send({type:"request-control"})) selectControl("", true);};
  el("chatForm").onsubmit=e=>{
    e.preventDefault();
    const input=el("chatText"), text=input.value.trim(), now=performance.now();
    if (text && now-lastChat>=300 && send({type:"chat", text})) { lastChat=now; addChat("我", text); input.value=""; }
  };
  el("voice").onclick=async()=>{
    if (microphone) { leaveCall(); return; }
    const generation = ++callGeneration, button=el("voice"), audio=el("callAudio");
    button.disabled=true;
    try {
      const stream=await navigator.mediaDevices.getUserMedia({audio:{echoCancellation:true,noiseSuppression:true}});
      const track=stream.getAudioTracks()[0];
      if (stopped || generation !== callGeneration) { track.stop(); return; }
      microphone=track;
      await voiceSender.replaceTrack(track);
      if (stopped || generation !== callGeneration) return;
      if (audio.srcObject) audio.play().catch(()=>{el("voiceStatus").textContent="浏览器阻止了通话音频播放。";});
      button.textContent="退出通话";
      el("voiceStatus").textContent="";
    } catch {
      leaveCall();
      if (!stopped) el("voiceStatus").textContent="无法使用麦克风，请检查浏览器权限。";
    } finally { button.disabled=false; }
  };
  el("cancelConnect").onclick=()=>{
    end("已取消连接。要再次连接，请向主机索取新链接。");
  };
  el("disconnect").onclick=()=>end("你已断开连接。");window.addEventListener("pagehide",()=>end("已断开。"));
  if (!match || !window.isSecureContext || !window.RTCPeerConnection || !window.crypto?.subtle) {
    el("connect").disabled=true;status(match?"请使用支持 WebRTC 的现代 HTTPS 浏览器。":"请打开 Host 生成的完整网页访问链接。");
  } else el("connect").onclick=()=>connect().catch(e=>end(e.message));
})();
