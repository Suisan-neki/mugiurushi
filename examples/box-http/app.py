# 箱（試験用ネットワークの上の依存先の代わり）の試験に使う、架空の小さな注文アプリ。
# 架空のデータだけを扱う。標準ライブラリだけで動く。
#
# この例は、次の架空の誤りを見つけるためのものである。
# 「外部の検査会社へ、検査の番号だけでよいのに患者の氏名まで送ってしまう」。
# 下の forward() は、受け取ったJSON（test_code と patient_name を含む）をそのまま外部へ送る。
# 送り先は環境変数 LAB_API_URL（例 http://lab.example.jp）で決め、コードに書かない。
import http.client
import json
import os
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MAX_BODY = 64 * 1024
FORWARD_TIMEOUT = 5


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """リダイレクトを追わない。3xx は HTTPError として、状態コードと本文をそのまま返させる。"""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def forward(order):
    """注文を外部の検査会社のAPIへ送る。(状態コード, 本文, Content-Type) を返す。"""
    url = os.environ["LAB_API_URL"].rstrip("/") + "/api/orders"
    # 架空の誤り：受け取ったJSONの中身（患者の氏名を含む）を、そのまま外部へ送っている。
    payload = order
    request = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with OPENER.open(request, timeout=FORWARD_TIMEOUT) as response:
            return response.status, response.read(), response.headers.get("Content-Type")
    except urllib.error.HTTPError as error:
        return error.code, error.read(), error.headers.get("Content-Type")


class Handler(BaseHTTPRequestHandler):
    # 読み取りの待ち時間の上限（秒）。本文が足りないまま接続が開いていても、送らずに終える。
    timeout = 10

    def reply(self, status, data, content_type="text/plain; charset=utf-8"):
        if isinstance(data, str):
            data = data.encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/health":
            self.reply(200, "ok\n")
        else:
            self.reply(404, "not found\n")

    def do_POST(self):
        if self.path != "/orders":
            self.reply(404, "not found\n")
            return
        raw = self.headers.get("Content-Length", "")
        if not raw.isascii() or not raw.isdigit() or len(raw) > 8:
            self.reply(400, "valid Content-Length is required\n")
            return
        length = int(raw)
        if length > MAX_BODY:
            self.reply(400, "body is larger than 64 KiB\n")
            return
        try:
            body = self.rfile.read(length)
        except (TimeoutError, OSError):
            # 本文の読み取りが時間切れ。保存も転送もせず、返せれば400を返して閉じる。
            self.close_connection = True
            try:
                self.reply(400, "timed out reading body\n")
            except OSError:
                pass
            return
        if len(body) != length:
            self.reply(400, "body is shorter than Content-Length\n")
            return
        try:
            order = json.loads(body)
            if not isinstance(order, dict):
                raise ValueError("not an object")
            order["test_code"]
        except (ValueError, KeyError):
            self.reply(400, "JSON with test_code is required\n")
            return
        try:
            status, data, content_type = forward(order)
        except (urllib.error.URLError, http.client.HTTPException, OSError, KeyError, ValueError) as error:
            reason = type(error).__name__
            self.reply(502, f"lab api unreachable: {reason}\n")
            return
        self.reply(status, data, content_type or "application/octet-stream")

    def log_message(self, format, *args):
        print("%s %s" % (self.address_string(), format % args), flush=True)


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
