# 対象が使うS3を試験用の代用で置き換える

対象のアプリがAmazon S3へ保存する処理を、試験用ネットワークの中の [moto](https://github.com/getmoto/moto)（server mode）で代用し、保存されたオブジェクトを判定条件の観測にする。Issue #256（親 #255）の資料である。実装は別のタスクが進めており、この資料の「基盤が行うこと」以下は、決まった仕様を書いたものである。実行して確かめた内容は、末尾の節にまとめ役が統合の後に追記する。

この資料での区別は次のとおり。

- 観測：実際に取得・実行して確かめた事実。出典か日付を添える。
- 仕様：Issue #256で決め、ほかのタスクがその形で実装するもの。
- 推測：資料や報告から考えたが、確かめていないもの。
- 未確認：確かめていないもの。

## レシピの書き方

レシピの `containers` に `substitutes` を書く。

```json
"substitutes": [{"kind": "s3", "service": "s3", "buckets": ["uploads"]}]
```

- 代用は今は1件まで。`kind` は `s3` だけ。
- `service` は、試験用ネットワークの中でmotoに付ける名前。対象は `http://<service>:5000` へ接続する。`containers.services` には書かない（基盤が起動する）。
- `buckets` は1〜8件で、S3のバケット名の決まりに合うもの。基盤が作る。
- 対象のコンテナの `env` に、基盤が渡す環境変数と同じ名前（`AWS_ENDPOINT_URL_S3`、`AWS_ACCESS_KEY_ID`、`AWS_SECRET_ACCESS_KEY`、`AWS_REGION`、`AWS_DEFAULT_REGION`）を書くと拒否する。

例は [`examples/s3-substitute/recipe.json`](../examples/s3-substitute/recipe.json)。runtimeは `http` で、対象のコンテナへ `POST /notes` を1回送る。本文は [`note.txt`](../examples/s3-substitute/note.txt)。`source` の `repository` と `commit` は、このリポジトリを指す形の例の値である。`commit` は、この例のファイル（app.py など）を含むコミット（統合の後のコミット）に書き換えてから実行する。今の値のコミットには、これらのファイルが含まれない。

対象のコンテナには、`command` ではなく `entrypoint`（配列。最初の要素が実行ファイル）を書く。motoのイメージのENTRYPOINTが `moto_server` で、`command` はその引数にしかならないため、`entrypoint` で上書きする（`Service` への項目の追加は別のタスクで実装する）。

## 基盤が行うこと（仕様）

1. 固定したイメージ `motoserver/moto@sha256:344e076f31ad1f5ff1ec4492f741e7d42911d1c7a1ef9b1590f56c340b968513`（moto 5.2.6.dev）を、`service` の名前、待ち受け5000、`S3_IGNORE_SUBDOMAIN_BUCKETNAME=true` で起動する（役割は `other`）。
2. 準備ができたら（`GET /moto-api/`）、署名した `PUT /<bucket>` で各バケットを作る。
3. そのあと、役割が `app` のコンテナを起動する。対象には `AWS_ENDPOINT_URL_S3=http://<service>:5000`、`AWS_ACCESS_KEY_ID`、`AWS_SECRET_ACCESS_KEY`（架空のダミー）、`AWS_REGION=us-east-1`、`AWS_DEFAULT_REGION=us-east-1` を渡す。boto3 1.44.9はリージョンを `AWS_DEFAULT_REGION` から読み、`AWS_REGION` は読まないため、両方を渡す（まとめ役の確認、2026-11-29）。
4. 試行の操作の後に、各バケットの一覧（ListObjectsV2）と各オブジェクトの中身を、SigV4で署名して読む。この読み出しが観測の種類 `object_storage` である。

## 判定条件

`{"method": "object_storage", "target": "<バケット名>", "expect": ...}`。`target` を省略するとすべてのバケットを対象にする。

| expect | text | 意味 |
|---|---|---|
| `contains` / `not_contains` | 必須（`{{test_value}}` を使える） | オブジェクトの中身に文字列を含むか／含まないか |
| `zero` / `nonzero` | なし | オブジェクトの件数が0か、1以上か |
| `equal` / `not_equal` | 必須（例 `AES256`） | 保存の要求で指定された `x-amz-server-side-encryption` の値が、すべてのオブジェクトでtextと同じか／どれもtextと同じでないか |

読み出しに失敗した場合と、上限を超えて最後まで読めなかった場合は、「無いこと」（`zero`、`not_contains`、`not_equal` の合格）を判定せず「未確認」にする。バケットが無いことも「0件」とは扱わない。

## 確かめられないこと

分かるのは、対象が暗号化を指定して保存を頼んだところまでである。次は確かめていない。

- 保存されたデータが実際に暗号化されているか。motoが返す値は、要求で指定された値である。
- IAMの権限。motoは既定で、要求の署名と権限を検査しない。署名なしのGETでオブジェクトを読むと403だが、偽の署名では200だった（観測、2026-11-29、まとめ役）。権限の不足で拒否されるかどうかは、この代用では観測できない。
- KMSの鍵の扱い、ライフサイクル（保存期間・削除）、バージョニング、本物のS3との挙動の差。

## motoのserver modeの注意点

調べた出典：

- https://docs.getmoto.org/en/latest/docs/server_mode.html
- https://docs.getmoto.org/en/latest/docs/services/s3.html

調べた結果（出典の記述）：

- Server Modeの「The standalone server has some caveats with some services」で、hostsの追記が要ると書かれているのはs3-controlだけである。hostnameが `AWS_ACCOUNT_ID.localhost` の形になるため。S3ではhostsの追記は要らない。
- S3のページには、独自のホスト名をバケット名と取り違えることがあり、`S3_IGNORE_SUBDOMAIN_BUCKETNAME=true` にするとパスだけを見る、とある。そのため、バケットはパス形式（`/<bucket>/<key>`）で扱う。

実際の確認（観測、2026-11-29、まとめ役）：boto3 1.44.9（motoのイメージに入っている）は、`AWS_ENDPOINT_URL_S3=http://s3:5000` でパス形式（`PUT /uploads`、`PUT /uploads/note.txt`）で要求した。`ServerSideEncryption="AES256"` で保存した後、GETの応答に `x-amz-server-side-encryption: AES256` が付いた。

## MinIO・LocalStackを選ばなかった理由

Issue #256の「調べたこと（2026年11月）」による。

- MinIOは、2025年10月に公式のDockerイメージの配布を止めた。
- LocalStackは、2026.03.0以降は起動に認証トークンが必要になった。

試験を誰でも同じ手順で動かせるよう、トークンなしで、ダイジェストで固定できる公開イメージのmotoを選んだ。

## 接続先を環境変数で差し替えられない対象

基盤は環境変数（`AWS_ENDPOINT_URL_S3`）で接続先を渡す。SDKがこれを読まない対象は、環境変数だけでは代用につながらない。C++のSDKは自動では読まないという報告がある（推測。この資料では確かめていない）。その場合は、対象の独自の設定で接続先を `http://<service>:5000` に差し替える。候補はOrthancのS3保存プラグインである。設定の名前と、使うイメージにプラグインが含まれるかは、未確認（まとめ役が確かめて追記する）。

## 例のアプリの動かし方

[`examples/s3-substitute/app.py`](../examples/s3-substitute/app.py) は、標準ライブラリの `http.server` とboto3だけで動く架空のアプリである。`0.0.0.0:8080` で待ち受け、`GET /health` に200を返す。`POST /notes` の本文（1MiBまで）を、バケット `uploads` のキー `notes/<uuid4>.txt` へ `ServerSideEncryption="AES256"` で保存して201を返す。本文が `Content-Length` より短い、`Content-Length` が無い・不正・1MiB超のときは400で、保存しない。本文が足りないまま10秒を超えたときも、保存せずに接続を閉じる。保存に失敗すると502と短い理由を返す。キーは `notes/<uuid4>.txt` で、再起動しても上書きしない。接続先と資格情報はコードに書かず、`boto3.client("s3")` の既定の環境変数の読み込みに任せる。

手元で試すには、motoを起動して `AWS_ENDPOINT_URL_S3`、`AWS_ACCESS_KEY_ID`、`AWS_SECRET_ACCESS_KEY`（架空の値）、`AWS_DEFAULT_REGION=us-east-1` を設定し、`uploads` を作ってから `python3 app.py` を動かす。レシピでは、対象のコンテナにmotoと同じイメージを使う（boto3が入っているため）。

### レシピを実装に載せるときの制約（コードを読んだ結果）

2026-11-29時点の `src/container.rs`、`src/execution.rs` を読んだ結果。実行はしていない。

- `command` は `docker run <イメージ> <command>` の引数として渡るだけで、上書きの項目がなかった。motoのイメージのENTRYPOINTは `["/usr/local/bin/moto_server","-H","0.0.0.0"]`（`docker image inspect`）のため、`command` ではアプリを起動できない。そこで `Service` に `entrypoint` を足し、指定したときだけ `--entrypoint <最初の要素>` を付け、残りを引数にする（まとめ役の決定、2026-11-29。実装は別のタスク）。レシピは `entrypoint` を使う。
- HTTP操作の本文（`body_file`）、パス、コンテナの `env` には `{{test_value}}` の置き換えが効かない。置き換えが効くのは、`args`、`input`、判定条件の `text` などである。本文はスナップショットのファイルをそのまま送る。そのため例の判定条件は、`{{test_value}}` ではなく、本文に固定で入れた文字列 `eel-s3-sample-note` を使う。`{{test_value}}` で見分けるには、本文への置き換えの対応が要る。
- `body_file` は、固定したコミットの中の相対パスである。

## 実際に動かして確かめたこと

まとめ役が統合の後に追記する。
