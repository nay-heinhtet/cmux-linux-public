#!/usr/bin/env python3
"""Tiny login site for browser checks: login_site.py [port].

GET /        -> greeting when the `session` cookie is set, else a login form
POST /login  -> sets a session cookie (no expiry) and redirects to /
GET /logout  -> clears it
"""
import http.server, sys, urllib.parse, html

FORM = """<!doctype html><title>Demo Login</title>
<body style="font-family:sans-serif;margin:40px">
<h1>Demo login</h1>
<form method="post" action="/login">
 <label>User <input id="user" name="user" autofocus></label>
 <button id="go" type="submit">Log in</button>
</form>
<p id="clicks">clicks: 0</p>
<button id="counter" onclick="this.dataset.n=(+this.dataset.n||0)+1;document.getElementById('clicks').textContent='clicks: '+this.dataset.n">Click me</button>
</body>"""

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def session(self):
        for part in self.headers.get("Cookie", "").split(";"):
            k, _, v = part.strip().partition("=")
            if k == "session" and v:
                return urllib.parse.unquote(v)
    def send(self, code, body, headers=()):
        self.send_response(code)
        for k, v in headers: self.send_header(k, v)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(body.encode())
    def do_GET(self):
        if self.path.startswith("/logout"):
            return self.send(302, "", [("Set-Cookie", "session=; Max-Age=0; Path=/"), ("Location", "/")])
        user = self.session()
        if user:
            return self.send(200, f"<!doctype html><title>Welcome {html.escape(user)}</title><body style='font-family:sans-serif;margin:40px'><h1 id='welcome'>Logged in as {html.escape(user)}</h1><p>Session cookie is set.</p><a href='/logout'>Log out</a></body>")
        self.send(200, FORM)
    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        form = urllib.parse.parse_qs(self.rfile.read(n).decode())
        user = form.get("user", ["guest"])[0]
        # "remember" keeps the login for 30 days (a persistent cookie).
        keep = "; Max-Age=2592000" if form.get("remember") else ""
        self.send(302, "", [("Set-Cookie", f"session={urllib.parse.quote(user)}; Path=/; HttpOnly{keep}"), ("Location", "/")])

port = int(sys.argv[1]) if len(sys.argv) > 1 else 8765
http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
