# 代用のS3の試験に使う、架空の小さなメモ保存アプリ。架空のデータだけを扱う。
# 標準ライブラリのhttp.serverとboto3だけで動く。
# S3の接続先と資格情報はコードに書かず、boto3の既定の環境変数
# （AWS_ENDPOINT_URL_S3、AWS_ACCESS_KEY_ID、AWS_SECRET_ACCESS_KEY、AWS_REGION）に任せる。
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import boto3
from botocore.exceptions import BotoCoreError, ClientError

BUCKET = "uploads"
MAX_BODY = 1024 * 1024

client = boto3.client("s3")


class Handler(BaseHTTPRequestHandler):
    # 読み取りの待ち時間の上限（秒）。本文が足りないまま接続が開いていても、保存せずに終える。
    timeout = 10

    def reply(self, status, text):
        data = text.encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/health":
            self.reply(200, "ok\n")
        else:
            self.reply(404, "not found\n")

    def do_POST(self):
        if self.path != "/notes":
            self.reply(404, "not found\n")
            return
        raw = self.headers.get("Content-Length", "")
        if not raw.isascii() or not raw.isdigit() or len(raw) > 8:
            self.reply(400, "valid Content-Length is required\n")
            return
        length = int(raw)
        if length > MAX_BODY:
            self.reply(400, "body is larger than 1 MiB\n")
            return
        try:
            body = self.rfile.read(length)
        except (TimeoutError, OSError):
            self.close_connection = True
            return
        if len(body) != length:
            self.reply(400, "body is shorter than Content-Length\n")
            return
        key = f"notes/{uuid.uuid4()}.txt"
        try:
            client.put_object(
                Bucket=BUCKET,
                Key=key,
                Body=body,
                ServerSideEncryption="AES256",
            )
        except (BotoCoreError, ClientError) as error:
            self.reply(502, f"storage failed: {type(error).__name__}\n")
            return
        self.reply(201, f"stored {key}\n")

    def log_message(self, format, *args):
        print("%s %s" % (self.address_string(), format % args), flush=True)


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
