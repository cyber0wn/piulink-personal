"""Protected display preparation for an isolated packaged Host and Qt Client."""

import base64
import configparser
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import socket
import ssl
import stat
import struct
import subprocess
import tempfile
from urllib.parse import urlencode
import uuid
import xml.etree.ElementTree as ET


TOKEN = re.compile(r"[A-F0-9]{64}")
APPROVAL_EVENT = r"^Device access approval (\{.+\})$"
MAX_ACCESS_FRAME = 4096
MAX_RESPONSE = 32768


def _openssl(*arguments, data=None):
    return subprocess.run(["/usr/bin/openssl", *arguments], input=data, capture_output=True,
                          timeout=5, check=True).stdout


def _fingerprint(value):
    return hashlib.sha256(value).hexdigest().upper()


def _write_private(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as output:
        output.write(data)


def _qt_pem(value):
    value = value.strip('"')
    if value.startswith("@ByteArray(") and value.endswith(")"):
        value = value[11:-1]
    return value.replace("\\r", "\r").replace("\\n", "\n")


def _qt_encode_pem(pem_text):
    escaped = pem_text.replace("\r", "\\r").replace("\n", "\\n")
    return f'"@ByteArray({escaped})"'


def _write_portable_qt_ini(home, cert_pem, key_pem, unique_id, host_entry=None):
    ini_dir = home / "moonlight-stream.com"
    ini_dir.mkdir(parents=True, exist_ok=True)
    ini_path = ini_dir / "Moonlight.ini"
    lines = [
        "[General]",
        f"certificate={_qt_encode_pem(cert_pem)}",
        f"key={_qt_encode_pem(key_pem)}",
        f"uniqueid={unique_id}",
    ]
    if host_entry is not None:
        lines.extend([
            "",
            "[hosts]",
            f"1\\hostname={host_entry['address']}",
            f"1\\manualaddress={host_entry['address']}",
            f"1\\manualport={host_entry['port']}",
            f"1\\srvcert={_qt_encode_pem(host_entry['srvcert_pem'])}",
            f"1\\uuid={host_entry['uuid']}",
            "size=1",
        ])
    if ini_path.exists():
        ini_path.unlink()
    _write_private(ini_path, ("\n".join(lines) + "\n").encode("utf-8"))


def _read_frame(stream):
    header = stream.read(4)
    if len(header) != 4:
        raise RuntimeError("Incomplete device access frame header.")
    size, = struct.unpack(">I", header)
    if not 1 <= size <= MAX_ACCESS_FRAME:
        raise RuntimeError("Invalid device access frame size.")
    body = stream.read(size)
    if len(body) != size:
        raise RuntimeError("Incomplete device access frame body.")
    return json.loads(body)


class ProtectedAccess:
    def __init__(self, server, home, port, display_id, address):
        home = Path(home).resolve(strict=True)
        scratch = Path(tempfile.gettempdir()).resolve(strict=True)
        metadata = home.stat()
        if (scratch not in home.parents or not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.getuid()
                or metadata.st_mode & 0o077 or not (home / "portable.dat").is_file()
                or not 1024 <= port <= 65500 or port == 47989 or address not in ("127.0.0.1", "::1")):
            raise ValueError("Device access requires a private portable profile and isolated loopback port.")
        self.server = server
        self.address = address
        self.https_port = port - 5
        self.companion_port = port + 22
        self.display_id = display_id
        self.home = home

        tmp_cnf = home / "protected-loopback-init-client.cnf"
        tmp_key = home / "protected-loopback-init-key.pem"
        tmp_cert = home / "protected-loopback-init-cert.pem"
        try:
            tmp_cnf.write_text(
                "[req]\ndistinguished_name=subject\nx509_extensions=extensions\n"
                "[subject]\n[extensions]\nbasicConstraints=critical,CA:FALSE\n"
                "keyUsage=critical,digitalSignature\nextendedKeyUsage=clientAuth\n",
                encoding="ascii",
            )
            _openssl(
                "req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes",
                "-subj", "/CN=Moonlight", "-days", "1",
                "-config", str(tmp_cnf), "-keyout", str(tmp_key), "-out", str(tmp_cert),
            )
            self.client_cert_pem = tmp_cert.read_text(encoding="ascii")
            self.client_key_pem = tmp_key.read_text(encoding="ascii")
        finally:
            tmp_cnf.unlink(missing_ok=True)
            tmp_cert.unlink(missing_ok=True)
            tmp_key.unlink(missing_ok=True)
        self.unique_id = uuid.uuid4().hex[:16]
        _write_portable_qt_ini(home, self.client_cert_pem, self.client_key_pem, self.unique_id)

        self.host_pem_text = (home / "host/host.pem").read_text(encoding="ascii")
        self.host_der = ssl.PEM_cert_to_DER_cert(self.host_pem_text)
        public_pem = _openssl("x509", "-noout", "-pubkey", data=self.host_pem_text.encode("ascii"))
        self.host_pin = _fingerprint(_openssl("pkey", "-pubin", "-outform", "der", data=public_pem))

        self.owner = _fingerprint(ssl.PEM_cert_to_DER_cert(self.client_cert_pem))
        identity = home / "protected-loopback-client.pem"
        _write_private(identity, (self.client_cert_pem + "\n" + self.client_key_pem).encode("ascii"))
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.tls.check_hostname = False
        self.tls.verify_mode = ssl.CERT_NONE
        try:
            self.tls.load_cert_chain(identity)
        finally:
            identity.unlink()

        self.signing_key = home / "protected-loopback-signing.pem"
        _write_private(self.signing_key, _openssl("ecparam", "-name", "prime256v1", "-genkey", "-noout"))
        self.public_key = _openssl("pkey", "-pubout", "-outform", "der", "-in", str(self.signing_key))

    def enroll_qt(self, host_id, port):
        """Record the verified Host TLS pin in the isolated Qt settings."""
        _write_portable_qt_ini(
            self.home,
            self.client_cert_pem,
            self.client_key_pem,
            self.unique_id,
            host_entry={
                "uuid": str(uuid.UUID(host_id)),
                "address": self.address,
                "port": port,
                "srvcert_pem": self.host_pem_text,
            },
        )
        settings = configparser.RawConfigParser()
        with (self.home / "moonlight-stream.com/Moonlight.ini").open(encoding="utf-8") as ini:
            settings.read_file(ini)
        pins = [_qt_pem(value) for section in ("hosts", "hostsbackup")
                if settings.has_section(section) for name, value in settings.items(section)
                if name.endswith(r"\srvcert")]
        if self.host_der not in [ssl.PEM_cert_to_DER_cert(pin) for pin in pins if pin]:
            raise RuntimeError("The isolated Qt identity did not pin the fixture Host.")

    def authorize_and_enroll(self, host_id, port):
        """Approve the Qt client identity via DeviceAccess and enroll its pinned host cert."""
        lease = self.prepare()
        self.enroll_qt(host_id, port)
        return lease

    def verify_and_prepare(self, host_id, port):
        """Check protected admission, enroll Qt, and return a fresh prepared lease."""
        if self._local("Device", "devices")["devices"]:
            raise RuntimeError("Expected an empty device list before protected device access.")

        settings = self._owner_command("device-access-set", '{"enabled":true}')
        if not settings["enabled"] or settings["hostFingerprint"] != self.host_pin:
            raise RuntimeError("The fixture Host did not enable pinned device access.")
        self._authorize("deny")
        try:
            self._request(self.https_port, "GET", "/applist")
        except (ssl.SSLError, ConnectionResetError, http.client.RemoteDisconnected):
            pass
        else:
            raise RuntimeError("A declined device access request unexpectedly enrolled the Qt identity.")

        permit = self._authorize("once")
        self._require_permit()
        request = self._prepare(permit)
        if self._post("/v1/displays/lease", {"requestId": request, "action": "abort"}) != (
                200, {"status": "accepted"}):
            raise RuntimeError("The fixture Host did not release the prepared display.")
        self._require_permit(permit)
        self.enroll_qt(host_id, port)
        return self.prepare()

    def prepare(self):
        """Approve the isolated Qt identity once and consume its permit for a display."""
        return self._prepare(self._authorize("once"))

    def verify_physical_display_mode(self, lease):
        """Exercise the same physical mode contract used by the desktop Client."""
        path = "/v1/displays/session"
        session = str(uuid.UUID(lease))
        status, original = self._post(path, {"sessionId": session, "action": "list"})
        desktop = original.get("captureDesktop") or {}
        if status != 200 or desktop.get("current") != {"width": 1920, "height": 1080, "fps": 60}:
            raise RuntimeError(f"The fixture did not advertise the original physical mode: {original}")
        target = {"width": 1600, "height": 900, "fps": 60}
        key = desktop.get("key")
        output = next((output for output in original.get("outputs", []) if output.get("capture")), {})
        if not isinstance(key, str) or output.get("key") != key or output.get("virtual") is not False or target not in desktop.get("modes", []):
            raise RuntimeError("The fixture did not advertise the target on its active physical output.")
        command = {"sessionId": session, "action": "resize-display-stream", "key": key,
                   "width": target["width"], "height": target["height"]}
        if self._post(path, dict(command, sessionId=str(uuid.uuid4()))) != (403, {"error": "session_required"}):
            raise RuntimeError("A stale session could change the physical mode.")
        if self._post(path, dict(command, width=1610)) != (409, {"error": "display_mode_unavailable"}):
            raise RuntimeError("The fixture accepted an unadvertised physical mode.")
        if self._post(path, dict(command, width=1440)) != (409, {"error": "display_mode_unavailable"}):
            raise RuntimeError("The fixture did not reject the intentional encoder startup failure.")
        status, rolled_back = self._post(path, {"sessionId": session, "action": "list"})
        if (status != 200 or (rolled_back.get("captureDesktop") or {}).get("current") != desktop["current"] or
                rolled_back.get("encodedVideo") != original.get("encodedVideo")):
            raise RuntimeError(f"The fixture did not roll back the unsuccessful mode change: {rolled_back}")
        status, changed = self._post(path, command)
        if (status != 200 or (changed.get("captureDesktop") or {}).get("current") != target or
                changed.get("encodedVideo") != dict(target, fps=30)):
            raise RuntimeError(f"The fixture did not acknowledge the physical and encoded modes: {changed}")

    def verify_virtual_displays(self, lease, mode_root=None):
        session = str(uuid.UUID(lease))

        def command(action, expected_status=200, **arguments):
            status, body = self._post("/v1/displays/session", {"sessionId": session, "action": action, **arguments})
            if status != expected_status:
                raise RuntimeError(f"Virtual display {action} returned {status}: {body}")
            return body

        initial = command("list")
        initial_keys = {row["key"] for row in initial["outputs"]}
        primary = next((row for row in initial["outputs"] if row["capture"] and not row["virtual"]), None)
        owner = [row for row in initial["outputs"] if row["virtual"]]
        if (initial.get("createStatus") != "available" or initial.get("virtualCount") != 1 or
                primary is None or len(owner) != 1 or owner[0].get("removeAllowed") is True):
            raise RuntimeError(f"Unexpected initial virtual display catalogue: {initial}")
        if command("create", 409, expectedCount=2) != {"error": "outputs_changed"}:
            raise RuntimeError("A stale output count was accepted.")
        if command("create", 403, expectedCount=1, sessionId=str(uuid.uuid4())) != {"error": "session_required"}:
            raise RuntimeError("An unrelated lease was allowed to create a virtual display.")
        created = command("create", expectedCount=1)
        created_outputs = [row for row in created["outputs"] if row["key"] not in initial_keys]
        if (created.get("virtualCount") != 2 or len(created_outputs) != 1 or
                not all(created_outputs[0].get(field) is True for field in ("virtual", "captureAllowed", "removeAllowed"))):
            raise RuntimeError(f"The session's new virtual display was not advertised: {created}")
        key = created_outputs[0]["key"]
        if command("disable", 409, key=owner[0]["key"]) != {"error": "output_protected"}:
            raise RuntimeError("A session could remove the local owner's virtual display.")
        captured = command("capture", key=key)
        if not any(row["key"] == key and row["capture"] for row in captured["outputs"]):
            raise RuntimeError("The newly created virtual output did not become the capture source.")
        if command("disable", 409, key=key) != {"error": "output_protected"}:
            raise RuntimeError("The Host removed its active capture output.")
        if mode_root is not None:
            self._verify_virtual_display_mode(command, key, captured, mode_root)
        restored = command("capture", key=primary["key"])
        if not any(row["key"] == primary["key"] and row["capture"] for row in restored["outputs"]):
            raise RuntimeError("The original physical capture could not be restored.")
        removed = command("disable", key=key)
        if removed.get("virtualCount") != 1 or {row["key"] for row in removed["outputs"]} != initial_keys:
            raise RuntimeError(f"Removal did not preserve the original catalogue: {removed}")
        if mode_root is not None:
            (mode_root / "force-single-mode").touch()
        recreated = command("create", expectedCount=1)
        if recreated.get("virtualCount") != 2:
            raise RuntimeError("The Host could not recreate the session's virtual output.")
        if mode_root is not None:
            added = next((row for row in recreated["outputs"] if row["key"] not in initial_keys), None)
            if added is None or command("capture", key=added["key"]).get("virtualDesktop") is not None:
                raise RuntimeError("A single-mode fallback advertised a virtual resize capability.")

    @staticmethod
    def _verify_virtual_display_mode(command, key, captured, mode_root):
        desktop = captured.get("virtualDesktop") or {}
        original = desktop.get("current") or {}
        encoded = captured.get("encodedVideo") or {}
        target = {"width": 1920, "height": 1080, "fps": original.get("fps")}
        bad_mode = {"width": 1440, "height": 810, "fps": original.get("fps")}
        if (desktop.get("key") != key or desktop.get("resizeStreamAllowed") is not True or
                captured.get("captureDesktop") is not None or original == target or
                target not in desktop.get("modes", []) or bad_mode not in desktop["modes"]):
            raise RuntimeError(f"The fixture did not advertise eligible virtual modes: {captured}")
        if command("resize-stream", 409, key=key, width=1910, height=1080) != {"error": "display_mode_unavailable"}:
            raise RuntimeError("The fixture accepted a virtual mode it had not advertised.")
        if command("resize-stream", 409, key=key, width=1440, height=810) != {"error": "display_mode_unavailable"}:
            raise RuntimeError("The fixture did not reject the intentional virtual encoder startup failure.")
        rolled_back = command("list")
        if (rolled_back.get("virtualDesktop") or {}).get("current") != original or rolled_back.get("encodedVideo") != encoded:
            raise RuntimeError(f"The fixture did not roll back the virtual selection: {rolled_back}")
        changed = command("resize-stream", key=key, width=target["width"], height=target["height"])
        if ((changed.get("virtualDesktop") or {}).get("current") != target or
                changed.get("encodedVideo") != dict(target, fps=encoded.get("fps")) or
                not any(row["key"] == key and row["capture"] for row in changed["outputs"])):
            raise RuntimeError(f"Virtual resize failed to acknowledge the desktop, encoder and capture identity: {changed}")
        (mode_root / "fail-mode-command").touch()
        failed = command("resize-stream", 409, key=key, width=original["width"], height=original["height"])
        if failed != {"error": "output_restore_pending"}:
            raise RuntimeError(f"The fixture did not report the virtual mode helper failing: {failed}")
        physical_state = mode_root.parent / "fixture-display-mode"
        if physical_state.exists() and physical_state.read_text(encoding="utf-8") != "2":
            raise RuntimeError("A failed virtual mode worker released the active physical mode configuration.")

    def verify_consumed(self, lease):
        """Check that a prepared ID cannot launch again after its stream ends."""
        if self._local("Session", "session").get("session") is not None:
            raise RuntimeError("Disconnect the protected fixture stream before checking lease replay.")
        query = urlencode({
            "appid": 1, "mode": "1280x720x30", "rikey": os.urandom(16).hex(), "rikeyid": 1,
            "surroundAudioInfo": 196610, "localAudioPlayMode": 0, "corever": 1,
            "piulinkPrepared": str(uuid.UUID(lease)),
        })
        status, body = self._request(self.https_port, "GET", "/launch?" + query)
        reply = ET.fromstring(body)
        if status != 200 or reply.get("status_code") != "403" or reply.findtext("gamesession") != "0":
            raise RuntimeError("The fixture Host did not reject reuse of a consumed launch lease.")
        if self._local("Session", "session").get("session") is not None:
            raise RuntimeError("A rejected lease replay unexpectedly created a session.")

    def _owner_command(self, command, payload):
        return self._local("Device access", command, payload)["settings"]

    def _local(self, label, command, payload=""):
        request = str(uuid.uuid4())
        self.server.send(f"{command} {request} {payload}".rstrip())
        response = json.loads(self.server.expect(rf"^{label} reply {request} (\{{.+\}})$", 8)[1])
        if response.get("ok") is not True:
            raise RuntimeError(f"The fixture Host rejected {command}.")
        return response

    def _check_peer(self, tls):
        if tls.getpeercert(binary_form=True) != self.host_der:
            raise RuntimeError("The fixture Host TLS certificate did not match the native Qt pin.")

    def _authorize(self, choice):
        with socket.create_connection((self.address, self.companion_port), timeout=8) as raw:
            raw.sendall(b"\x01")
            with self.tls.wrap_socket(raw, server_hostname="piulink-device-access") as tls:
                self._check_peer(tls)
                with tls.makefile("rb") as frames:
                    nonce = _read_frame(frames).get("nonce")
                    if not isinstance(nonce, str) or not TOKEN.fullmatch(nonce):
                        raise RuntimeError("The fixture Host did not send a valid device access challenge.")
                    transcript = f"piulink-device-access-v1\n{self.host_pin}\n{nonce}\n{self.owner}".encode("ascii")
                    signature = _openssl("dgst", "-sha256", "-sign", str(self.signing_key), data=transcript)
                    proof = json.dumps({
                        "key": base64.b64encode(self.public_key).decode("ascii"),
                        "signature": base64.b64encode(signature).decode("ascii"),
                        "name": "Isolated Qt loopback fixture",
                        "requestApproval": True,
                        "directAddress": True,
                    }).encode("ascii")
                    tls.sendall(struct.pack(">I", len(proof)) + proof)
                    event = json.loads(self.server.expect(APPROVAL_EVENT, 8)[1])
                    if event.get("canTrust") is not True or event.get("fingerprint") != _fingerprint(self.public_key):
                        raise RuntimeError("The owner prompt did not identify the fixture's signing key.")
                    approval = str(uuid.UUID(event["id"]))
                    self._owner_command("device-access-decide", f"{approval} {choice}")
                    response = _read_frame(frames)
        permit = response.get("launchPermit")
        if choice == "deny":
            if response != {"status": "Declined", "launchPermit": None, "method": None}:
                raise RuntimeError("A declined device access request unexpectedly granted a permit.")
        elif (response.get("status") != "Authorized" or response.get("method") != "once"
              or not isinstance(permit, str) or not TOKEN.fullmatch(permit)):
            raise RuntimeError("The owner approved the device once but no valid permit was issued.")
        return permit

    def _post(self, path, payload):
        status, body = self._request(self.companion_port, "POST", path, payload)
        return status, json.loads(body)

    def _request(self, port, method, path, payload=None):
        connection = http.client.HTTPSConnection(self.address, port, context=self.tls, timeout=5)
        try:
            connection.connect()
            self._check_peer(connection.sock)
            if payload is None:
                connection.request(method, path)
            else:
                connection.request(method, path, json.dumps(payload), {"Content-Type": "application/json"})
            response = connection.getresponse()
            body = response.read(MAX_RESPONSE + 1)
            if len(body) > MAX_RESPONSE:
                raise RuntimeError("The fixture Host sent an oversized authorization response.")
            return response.status, body
        finally:
            connection.close()

    def _select(self, permit):
        request = str(uuid.uuid4())
        payload = {"requestId": request, "deviceId": f"macos:{self.display_id}", "exclusive": False}
        if permit is not None:
            payload["accessPermit"] = permit
        return request, self._post("/v1/displays/select", payload)

    def _require_permit(self, permit=None):
        if self._select(permit)[1] != (403, {"error": "device_authorization_required"}):
            raise RuntimeError("The fixture Host did not require a fresh permit for display preparation.")

    def _prepare(self, permit):
        request, response = self._select(permit)
        if response != (200, {"status": "ready", "requestId": request}):
            raise RuntimeError("The fixture Host did not prepare the authorized display.")
        return request
