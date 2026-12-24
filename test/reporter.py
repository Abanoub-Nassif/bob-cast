import http.server, socketserver, urllib.parse

class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        q = urllib.parse.urlparse(self.path)
        if q.path == '/log':
            msg = urllib.parse.parse_qs(q.query).get('m', [''])[0]
            with open('/tmp/report.log', 'a') as f:
                f.write(msg.replace('\n', '\\n') + '\n')
        self.send_response(200)
        self.send_header('Access-Control-Allow-Origin', '*')
        self.end_headers()
        self.wfile.write(b'ok')

    def log_message(self, *a):
        pass

socketserver.TCPServer.allow_reuse_address = True
socketserver.TCPServer(('127.0.0.1', 8099), H).serve_forever()
