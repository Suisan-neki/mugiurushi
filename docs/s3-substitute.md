# 対象が使うS3を試験用の代用で置き換える

対象のアプリがAmazon S3へ保存する処理を、試験用ネットワークの中の [moto](https://github.com/getmoto/moto)（server mode）で代用し、保存されたオブジェクトを判定条件の観測にする。Issue #256（親 #255）の資料である。

この資料での区別は次のとおり。

- 観測：実際に取得・実行して確かめた事実。日付を添える。
- 実装：このリポジトリのコードが行うこと。
- 推測：資料や報告から考えたが、確かめていないもの。
- 未確認：確かめていないもの。

## レシピの書き方

レシピの `containers` に `substitutes` を書く。

```json
"substitutes": [{"kind": "s3", "service": "s3", "buckets": ["uploads"]}]
```

- 代用は今は1件まで。`kind` は `s3` だけ。
- `service` は、試験用ネットワークの中でmotoに付ける名前。対象は `http://<service>:5000` へ接続する。`containers.services` には書かない（基盤が起動する）。英小文字で始まり英小文字か数字で終わる、英小文字・数字・ハイフンの32文字以内で、ほかのコンテナの名前・別名・`<名前>-real` と重ならないこと。`localhost` などコンテナの `/etc/hosts` に既定で入る名前は使えない。
- `buckets` は1〜8件で、S3のバケット名の決まり（3〜63文字、予約された接頭辞・接尾辞を除く）に合うもの。基盤が作る。
- 役割が `app` のコンテナが1件以上要る。その `env` に、基盤が渡す環境変数と同じ名前（`AWS_ENDPOINT_URL_S3`、`AWS_ACCESS_KEY_ID`、`AWS_SECRET_ACCESS_KEY`、`AWS_REGION`、`AWS_DEFAULT_REGION`）を書くと拒否する。`AWS_IGNORE_CONFIGURED_ENDPOINT_URLS` も、値が `false` 以外なら拒否する（SDKが渡した接続先を無視するため）。
- コンテナの件数の上限（8件）は、代用のコンテナを足した後の数で数える。

例は [`examples/s3-substitute/recipe.json`](../examples/s3-substitute/recipe.json)。runtimeは `http` で、対象のコンテナへ `POST /notes` を1回送る。本文は [`note.txt`](../examples/s3-substitute/note.txt)。`source.commit` は、この例のファイル（app.py など）が入る前のコミットを指している。実行するときは、この例のファイルを含むコミットに書き換える。

対象のコンテナには、`command` ではなく `entrypoint`（配列。最初の要素が実行ファイル）を書く。motoのイメージのENTRYPOINTは `["/usr/local/bin/moto_server","-H","0.0.0.0"]` で、`command` はその引数にしかならないためである。`entrypoint` は最初の要素を `docker run --entrypoint` に渡し、残りをイメージ名の後ろ・`command` の前に置く（[固定版実行と制約](pinned-execution.md)）。

HTTP操作の本文（`body_file`）、パス、コンテナの `env` には `{{test_value}}` の置き換えが効かない。本文は固定したコミットのファイルをそのまま送る。そのため例の判定条件は、本文に入れた架空の固定の文字列 `eel-s3-sample-note` を使う。

## 基盤が行うこと（実装）

1. 固定したイメージ `motoserver/moto@sha256:344e076f31ad1f5ff1ec4492f741e7d42911d1c7a1ef9b1590f56c340b968513`（moto 5.2.6.dev）を、`service` の名前、待ち受け5000、`S3_IGNORE_SUBDOMAIN_BUCKETNAME=true` で起動する（役割は `other`）。外部への通信の遮断と中継は、ほかのコンテナと同じ。
2. 準備ができたら（`GET /moto-api/`）、SigV4で署名した `PUT /<bucket>` で各バケットを作る。作れなければ、代用のコンテナを準備できなかったものとして記録し、後のコンテナを起動しない。
3. そのあと、役割が `app` のコンテナを起動する。対象には `AWS_ENDPOINT_URL_S3=http://<service>:5000`、`AWS_ACCESS_KEY_ID`・`AWS_SECRET_ACCESS_KEY`（架空のダミー）、`AWS_REGION=us-east-1`、`AWS_DEFAULT_REGION=us-east-1` を渡す。boto3 1.44.9はリージョンを `AWS_DEFAULT_REGION` から読み、`AWS_REGION` だけでは `None` だったため、両方を渡す（観測、2026-11-29）。
4. 試行の操作（HTTPの操作、ブラウザの操作、プロセスの実行）の後に、各バケットの一覧（ListObjectsV2）、各オブジェクトの中身、バケットの既定の暗号化（`GET /<bucket>?encryption`）を、SigV4で署名して読む。この読み出しが観測の種類 `object_storage` である。操作していない試行では読まない。
5. 記録（`execution.json` の `containers`）に、代用の宣言・バケットを作れたか・確かめていないこと（`substitutes`）と、読み出した結果（`object_storage`：件数、各オブジェクトの大きさ・SHA-256・暗号化の指定）を残す。中身そのものは記録に残さず、判定にだけ使う。
6. 読み出しの上限は、オブジェクト100件、1件1MiB、合計8MiB、一覧20ページ。超えた分は「最後まで読めていない」として記録する。

## 判定条件

`{"method": "object_storage", "target": "<バケット名>", "expect": ...}`。`target` を省略するとすべてのバケットを対象にする。`target` は宣言したバケットのどれかでなければならず、`substitutes` のないレシピでは使えない。

| expect | text | 意味 |
|---|---|---|
| `contains` / `not_contains` | 必須 | オブジェクトの中身に文字列を含むか／含まないか |
| `zero` / `nonzero` | なし | 一覧で見つけたオブジェクトの件数が0か、1以上か |
| `equal` / `not_equal` | 必須（例 `AES256`） | 応答の `x-amz-server-side-encryption` の値が、すべてのオブジェクトでtextと同じか／どれもtextと同じでないか |

- 一覧を読めなかった場合（バケットが無い場合を含む）と、上限を超えて最後まで読めなかった場合は、「無いこと」を根拠にした結果（`zero`、`not_contains`、`not_equal` の合格など）を出さず「観測できていない」にする。
- `equal` / `not_equal` は、バケットに既定の暗号化がある場合や、既定の暗号化を読めなかった場合は「観測できていない」にする。既定の暗号化でも応答に同じ値が付き、保存の要求で指定したかを区別できないためである。
- 記録から読み直した結果は中身を持たないので、中身による判定は「観測できていない」になる。件数はそのまま使える。

## 確かめられないこと

判定の記録の「確かめていないこと」に、次を書き足す。

- S3はmotoで代用した。本物のS3での動作は確かめていない。
- 保存されたデータが実際に暗号化されているか、KMSの鍵、IAMの権限、バケットの方針、ライフサイクル。分かるのは、対象が暗号化を指定して保存を頼んだところまでである。
- 資格情報と権限の誤り。motoは既定で要求の署名と権限を検査しない。署名なしのGETでオブジェクトを読むと403だが、偽の署名では200だった（観測、2026-11-29）。
- 接続先を環境変数で差し替えられない対象は、代用に届かないことがある。
- 試行の途中でバケットの既定の暗号化を設定して消した場合。基盤が確かめるのは、試行の後に既定の暗号化が無いことまでである。

## motoのserver modeの注意点

調べた出典：

- https://docs.getmoto.org/en/latest/docs/server_mode.html
- https://docs.getmoto.org/en/latest/docs/services/s3.html

調べた結果（出典の記述、2026-11-29）：

- Server Modeの「The standalone server has some caveats with some services」で、hostsの追記が要ると書かれているのはs3-controlだけである。hostnameが `AWS_ACCOUNT_ID.localhost` の形になるため。この実装はS3 Control APIを使わない。
- S3のページには、独自のホスト名をバケット名と取り違えることがあり、`S3_IGNORE_SUBDOMAIN_BUCKETNAME=true` にするとパスだけを見る、とある。そのため、この実装はバケットをパス形式（`/<bucket>/<key>`）で扱い、motoをこの設定で起動する。仮想ホスト形式（`<bucket>.<service>`）で要求するSDKは代用に届かない（名前を引けない）と考えられるが、確かめていない（推測）。

実際の確認（観測、2026-11-29）：boto3 1.44.9（motoのイメージに入っている）は、`AWS_ENDPOINT_URL_S3=http://s3:5000` でパス形式（`PUT /uploads`、`PUT /uploads/note.txt`）で要求した。`ServerSideEncryption="AES256"` で保存した後、GETの応答に `x-amz-server-side-encryption: AES256` が付いた。既定の暗号化のないバケットの `GET /<bucket>?encryption` は、404の `ServerSideEncryptionConfigurationNotFoundError` だった。

## MinIO・LocalStackを選ばなかった理由

Issue #256の「調べたこと（2026年11月）」による。

- MinIOは、2025年10月に公式のDockerイメージの配布を止めた。
- LocalStackは、2026.03.0以降は起動に認証トークンが必要になった。

トークンなしで、ダイジェストで固定できる公開イメージのmotoを選んだ。

## 接続先を環境変数で差し替えられない対象

基盤は環境変数（`AWS_ENDPOINT_URL_S3`）で接続先を渡す。SDKがこれを読まない対象は、対象の独自の設定で接続先を `http://<service>:5000` に差し替える。

OrthancのS3保存プラグインで確かめた（観測、2026-11-29、レシピではなくDockerを直接使った確認）：

- `orthancteam/orthanc@sha256:25738bcd515926ac8d33cacf09729a410a32c0a65d6cb8e61bd86fce81a4cd30`（2026-11-18作成）に `libOrthancAwsS3Storage.so`（AWS S3 Storage 2.5.4）が入っている。`AWS_S3_STORAGE_PLUGIN_ENABLED=true` で有効になる（イメージの `/startup/plugins-def.json`）。
- 設定の節は `AwsS3Storage`。環境変数 `ORTHANC__AWS_S3_STORAGE__BUCKET_NAME`、`__REGION`、`__ENDPOINT=http://s3:5000`、`__ACCESS_KEY`、`__SECRET_KEY`、`__VIRTUAL_ADDRESSING=false` で、外部への通信を遮断したネットワークの中のmotoへ、架空のDICOM（628バイト）を `POST /instances` で保存できた。motoのバケットに `<uuid>.dcm` が1件でき、暗号化の指定は無かった。
- `ENDPOINT` を書かず、`AWS_ENDPOINT_URL_S3=http://s3:5000` だけを渡すと、保存は「Could not resolve hostname」で失敗した。`s3` はそのネットワークで名前を引けるので、プラグインはこの環境変数を読まず、別のホストへ接続しようとしたと考えられる（推測。接続しようとしたホスト名は記録していない）。

Orthancを対象にしたレシピと判定は、このリポジトリには置いていない。

## 例のアプリ

[`examples/s3-substitute/app.py`](../examples/s3-substitute/app.py) は、標準ライブラリの `http.server` とboto3だけで動く架空のアプリである。`0.0.0.0:8080` で待ち受け、`GET /health` に200を返す。`POST /notes` の本文（1MiBまで）を、バケット `uploads` のキー `notes/<uuid4>.txt` へ `ServerSideEncryption="AES256"` で保存して201を返す。本文が `Content-Length` より短い、`Content-Length` が無い・不正・1MiB超のときは400で、保存しない。保存に失敗すると502と短い理由を返す。接続先と資格情報はコードに書かず、`boto3.client("s3")` の既定の環境変数の読み込みに任せる。レシピでは、対象のコンテナにmotoと同じイメージを使う（boto3が入っているため）。

## 実際に動かして確かめたこと

2026-11-29、統合した後のコミットで確かめた。

- `cargo test --locked --test substitute -- --ignored moto_substitute`：motoと、motoのイメージでboto3を動かす小さなアプリを `Session::start` で起動した。バケットができ、保存の前の一覧は0件で最後まで読め、アプリが保存したオブジェクトの中身とAES256を基盤が読めた。後片付けの後、コンテナとネットワークは残らなかった。
- 例のレシピ（`source.commit` をそのコミットに書き換えたもの）を `case execute --mode local` で実行した。motoとアプリが準備でき、バケット `uploads` を作り、`POST /notes` は201だった。判定条件3件（中身に `eel-s3-sample-note` を含む、件数が1以上、暗号化の指定が `AES256`）がすべて合格し、判定は「満たす」になった。判定の「確かめていないこと」に、上の「確かめられないこと」の文が入った。後に残った資源は無かった。
- 同じアプリで、判定条件を逆にしたレシピ（中身に含まない、0件、暗号化の指定が `aws:kms`）を実行すると、3件とも不合格で、判定は「満たさない」になった。
- 読み出しの失敗（バケットが無い、一覧が途中で切れる、上限を超える）で「無い」と扱わないことは、`src/object_storage.rs` の試験（架空の応答）で確かめた。実際のmotoで読み出しを失敗させる試行はしていない。
