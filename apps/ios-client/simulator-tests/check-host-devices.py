#!/usr/bin/env python3
"""Exercise the packaged arm64 iOS simulator client with temporary, paired TLS peers."""
import argparse
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import shutil
import ssl
import subprocess
import tempfile
import threading
import uuid

def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path, help="prepared Moonlight project")
    parser.add_argument("app", type=Path, help="Debug simulator Moonlight.app with packaged debug dylib")
    parser.add_argument("device", help="booted simulator UDID")
    args = parser.parse_args()
    project, app = args.project.resolve(), args.app.resolve()
    source = Path(__file__).with_name("HostDevices.m").resolve()
    with tempfile.TemporaryDirectory(prefix="piulink-ios-devices-") as folder:
        tmp=Path(folder)
        sdk=subprocess.check_output(["xcrun","--sdk","iphonesimulator","--show-sdk-path"],text=True).strip()
        includes = ["-I"+str(d) for d in [project/"Limelight", *(p for p in (project/"Limelight").rglob("*") if p.is_dir()), project/"moonlight-common/moonlight-common-c/src"]]
        includes.extend("-I"+str(h.parent) for h in app.parents[3].rglob("Host+CoreDataClass.h"))
        shutil.copy2(app/"Moonlight.debug.dylib",tmp)
        shutil.copytree(app/"Frameworks",tmp/"Frameworks",symlinks=True)
        run("xcrun","--sdk","iphonesimulator","clang","-target","arm64-apple-ios15.0-simulator","-isysroot",sdk,
            "-fobjc-arc","-fmodules","-include",str(project/"Limelight/Limelight-Prefix.pch"),*includes,
            source,tmp/"Moonlight.debug.dylib","-framework","UIKit","-framework","Security",
            "-Wl,-rpath,@executable_path","-Wl,-rpath,@executable_path/Frameworks","-o",tmp/"host-devices")
        for name in ["server","client"]:
            run("openssl","req","-x509","-nodes","-newkey","rsa:2048","-keyout",tmp/(name+".key"),
                "-out",tmp/(name+".pem"),"-days","1","-subj","/CN="+name,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        run("openssl","x509","-in",tmp/"server.pem","-outform","der","-out",tmp/"server.der")
        run("openssl","pkcs12","-export","-in",tmp/"client.pem","-inkey",tmp/"client.key","-out",tmp/"client.p12",
            "-passout","pass:fixture","-keypbe","PBE-SHA1-3DES","-certpbe","PBE-SHA1-3DES","-macalg","sha1")
        lease=str(uuid.uuid4())
        seen=[]
        class Peer(BaseHTTPRequestHandler):
            protocol_version="HTTP/1.1"
            def log_message(self,*args): pass
            def do_POST(self):
                import json
                assert self.path=="/v1/displays/input-status"
                assert json.loads(self.rfile.read(int(self.headers["Content-Length"])))=={
                    "sessionId":lease,"action":"virtualMicrophoneUse","capabilitiesOnly":True}
                data=b'{"supported":true,"backends":["usbip"]}'
                self.send_response(200);self.send_header("Content-Length", str(len(data)));self.send_header("Connection","close");self.end_headers()
                self.wfile.write(data)
                seen.append("probe")
            def do_GET(self):
                assert self.path=="/v1/microphone"
                assert self.headers["X-PiuLink-Session"]==lease and self.headers["X-PiuLink-Microphone-Backend"]=="usbip"
                import time
                if "rejected" in seen and "cancelled" not in seen:
                    self.connection.settimeout(4)
                    assert self.rfile.read(1) == b""
                    seen.append("cancelled")
                    return
                worker = "cancelled" in seen
                valid = "frames" not in seen or worker
                if not worker and valid: time.sleep(8.5)  # Cold Windows USB/IP input enumeration before the 101.
                self.send_response(101);self.send_header("Upgrade","piulink-microphone-v1");self.send_header("Connection","Upgrade")
                self.send_header("X-PiuLink-Input",base64.b64encode(b"Fixture input").decode())
                self.send_header("X-PiuLink-Microphone-Backend","usbip" if valid else "wasapi");self.end_headers()
                if worker and "denied" not in seen:
                    assert self.rfile.read(1) == b""
                    seen.append("denied")
                elif valid:
                    expected=bytes(i%113 for i in range(640))
                    for i in range(6):
                        assert self.rfile.read(640)==expected
                        if i in (0,5): self.wfile.write(b"\x01");self.wfile.flush()
                    seen.append("worker frames" if worker else "frames")
                else:
                    assert self.rfile.read(1)==b""
                    seen.append("rejected")
        server=ThreadingHTTPServer(("127.0.0.1",0),Peer)
        ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);ctx.load_cert_chain(tmp/"server.pem",tmp/"server.key")
        ctx.load_verify_locations(cafile=tmp/"client.pem");ctx.verify_mode=ssl.CERT_REQUIRED
        server.socket=ctx.wrap_socket(server.socket,server_side=True)
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            run("xcrun","simctl","spawn",args.device,str(tmp/"host-devices"),str(server.server_port),str(tmp/"server.der"),str(tmp/"client.p12"),lease,timeout=65)
            assert seen==["probe","frames","rejected","cancelled","denied","worker frames"],seen
        finally:
            server.shutdown()
            server.server_close()

if __name__=="__main__":
    main()
