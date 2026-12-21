"""Команда API админки: api.py '{"op":"state"}' (внутри пространства имён сервера)."""
import base64, hashlib, http.client, json, os, ssl, subprocess, sys
def link():
    s = subprocess.check_output([os.environ.get("BIN", "target/release") + "/lastcall-server", "admin-link", "127.0.0.1"], text=True).strip()
    s = s.split("://")[1]
    return json.loads(base64.urlsafe_b64decode(s + "=" * (-len(s) % 4)))
def call(body, secret=None):
    l = link()
    c = ssl.create_default_context(); c.check_hostname = False; c.verify_mode = ssl.CERT_NONE
    h = http.client.HTTPSConnection(l["h"], context=c, timeout=20)
    h.connect()
    assert hashlib.sha256(h.sock.getpeercert(True)).hexdigest() == l["f"], "отпечаток"
    h.request("POST", "/", json.dumps(body), {"Authorization": "Bearer " + (secret or l["s"])})
    r = json.loads(h.getresponse().read())
    if "error" in r: raise SystemExit("ОШИБКА: " + r["error"])
    return r["ok"]
if __name__ == "__main__": print(json.dumps(call(json.loads(sys.argv[1])), ensure_ascii=False))
