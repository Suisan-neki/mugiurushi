# 手に入らない依存先を「箱」で受ける

病院の部門システムや検査会社のAPIのように、本物も仕様も手に入らない依存先の代わりに、試験用ネットワークの上で依存先の名前で要求を受ける「箱」を置く。対象のコードは変えない。箱が受け取った要求を判定条件の観測にする。Issue #257（親 #255）の資料である。

この資料での区別は次のとおり。

- 観測：実際に取得・実行して確かめた事実。日付を添える。
- 実装：このリポジトリのコードが行うこと。
- 推測：資料や報告から考えたが、確かめていないもの。
- 未確認：確かめていないもの。

## レシピの書き方

レシピの `containers.boxes` に書く。

```json
"boxes": [{"name": "lab-api", "aliases": ["lab.example.jp"], "protocol": "http", "port": 80,
           "responses": [{"method": "POST", "path": "/api/orders", "status": 201,
                          "body": "{\"order_id\":\"FAKE-LAB-0001\"}", "content_type": "application/json"}]}]
```

- 箱は0〜4件。`protocol` は今は `http` だけ。`port` の既定は80。
- `name` と `aliases` が、試験用ネットワークの中で箱が受ける名前になる。対象は、本物の依存先を指す設定（例 `LAB_API_URL=http://lab.example.jp`）をそのままこの名前にする。
- `responses` は宣言した応答。`method` を省略するとすべての方法に当てはまる。`path` は問い合わせ（`?` 以降）を除いて完全一致で比べる。
- 宣言のない要求には、既定の応答（200、本文なし、ヘッダー `X-Mugiurushi-Box: default`）を返す。
- 箱は、外部への通信を遮断した試験（`egress` の既定）だけで使える。

例は [`examples/box-http/recipe.json`](../examples/box-http/recipe.json)。runtimeは `http` で、対象のコンテナ `orders` へ `POST /orders` を1回送る。本文は [`order.json`](../examples/box-http/order.json)。`source.commit` は、この例のファイル（app.py など）が入る前のコミットを指している。実行するときは、この例のファイルを含むコミットに書き換える。

対象のコンテナのイメージは `python@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016`（python:3.12-slim）で、`files` で `app.py` を置き、`command` で起動する。このイメージのENTRYPOINTは null、CMD は `["python3"]` で、`command` で起動できる（`docker image inspect` で確かめた、まとめ役の確認）。

HTTP操作の本文（`body_file`）には `{{test_value}}` の置き換えが効かない（#256で確かめた）。本文は固定したコミットのファイルをそのまま送る。そのため例の判定条件は、本文のファイルに入れた架空の固定の文字列（`FAKE-CBC-0042`、`FAKE-YAMADA-HANAKO`）を使う。

## 基盤が行うこと（実装）

1. 対象のコンテナより先に、基盤の実行ファイルを、固定したイメージ（`ubuntu@sha256:fe81560990fae86dc4743202b2cb4d3df98d0bcf949173cecef15ce1127ef852`。文を記録する中継と同じ）の中で `box` の副コマンドとして動かす。箱の前には、ほかのコンテナと同じ中継（nginx）を置き、中継が `name` と `aliases` の名前で受ける。中継の記録から、対象から箱への接続の数と、失敗した接続の数を数える。箱と中継の両方が待ち受けを始めてから（上限10秒）、後のコンテナを起動する。起動できなければ、箱の記録に理由を残し、後のコンテナを起動しない。
2. 受け取った要求をすべて記録する。方法、パス、問い合わせ、ヘッダー、本文（記録は1件64KiBまで。大きさとSHA-256は受け取った全体のもの。16MiBを超える本文は読むのをやめて413を返す）。要求は200件まで記録する。
3. 秘密の値に当たるヘッダーは、値を `(伏せた。Nバイト)` に置き換えて記録する。名前に `cookie`・`token`・`secret`・`password`・`key`・`auth`・`session`・`signature`・`credential`・`jwt`・`assertion`・`bearer` などを含むもの（`authorization`、`x-api-key`、`set-cookie2` など）と、名前にかかわらず値が `Bearer `・`Basic `・`Digest ` で始まるものである。値もそのハッシュも残さない。本文は伏せない。
4. 宣言した応答を返す。宣言がなければ既定の応答を返し、既定の応答だったことを要求ごとに記録する。
5. 試行の操作の後に、箱の記録（`execution.json` の `containers.boxes`）を読む。箱の宣言は `containers.box_declarations` に残す。

## 判定条件

`{"method": "box_received", "target": "<箱の名前>", "expect": "contains" | "not_contains", "text": "..."}`。`target` を省略するとすべての箱を対象にする。

| expect | 意味 |
|---|---|
| `contains` | 箱が受け取った要求（方法・パス・問い合わせ、伏せた後のヘッダー、本文）に文字列が含まれる |
| `not_contains` | どの要求にも文字列が含まれない |

ヘッダーの値は伏せた後で比べるので、伏せたヘッダーの値の文字列は見つけられない。

例の判定条件は2件ある。

- `contains` `FAKE-CBC-0042`：検査の番号が検査会社へ届いている。
- `not_contains` `FAKE-YAMADA-HANAKO`：患者の氏名が検査会社へ送られていない。この例のアプリは、氏名まで送る架空の誤りを持つ（`app.py` のコメント）。そのため、この条件は不合格になる想定である。判定は「満たさない」になる。

## 「送らなかった」と「送れなかった」の区別と限界

箱の記録の `delivery` は、次のどれかになる（実装）。

- `received`：要求を1件以上受け取った。
- `no_connection`（送らなかった）：要求が0件で、箱の前の中継に、対象からの接続の記録がない。
- `connection_failed`（送れなかった）：要求が0件で、中継が失敗した接続を記録した、または箱が準備できなかった。
- `unknown`（決められない）：箱の記録を読めない、中継が止まっている、中継の記録を読み切れない、接続したが要求を送らずに閉じた、試験の操作を行っていない、のどれか。

`connection_failed` と `unknown` の場合、記録を読み切れなかった場合、要求を受け取った箱でも失敗した接続がある場合は、文字列が見つからないことを根拠にした結果（`not_contains` の合格、`contains` の不合格）を出さず、未確認にする。要求を受け取らなかっただけでは、文字列を送っていないとは言えない場合があるためである。

限界：対象の側で名前を引けない、ポートが違う、HTTPSで送った、のいずれかでは、要求が中継まで届かないので、「送らなかった」と区別できないことがある。

## 確かめられないこと

判定の記録の「確かめていないこと」に、次を書き足す。

- 箱の応答は、宣言した応答であり、本物の依存先の応答ではない。
- 本物の依存先が要求を受け付けるか（認証、形式、TLS）は確かめていない。
- 箱が受け取った要求に含まれないものは確かめられない。対象の側で名前を引けない・ポートが違う・HTTPSで送った場合は、上の限界のとおり。

箱の応答を前提にした判定を、画面と書き出しでそうでない判定と区別して表示することは、#258 で足した（[判定の再現度](fidelity.md)）。#257 の範囲には含まない。

## 範囲外（後から足す）

- ファイル連携（SFTPや共有フォルダなど）。
- 独自のTCP通信。

どちらも今は扱わない。必要になったときに別の Issue で足す。

## 既存の取り組みとの違い

Issue #257 の本文による。

- スタブ（[Fowler](https://martinfowler.com/articles/mocksArentStubs.html)）は、試験のコードの中で部品を置き換える。箱は、アプリのコードを変えずに、試験用ネットワークの上で依存先の名前で受ける。[Hoverflyの解説（O'Reilly）](https://www.oreilly.com/content/modern-http-service-virtualization-with-hoverfly/)も、サービス仮想化をアプリの外に置くものとして、モックと区別している。
- サービス仮想化の道具（[WireMock](https://wiremock.org/docs/solutions/service-virtualization/)、Hoverfly、Keploy）について、WireMockの資料は「最初の仮想サービスを作る最も速い方法は本物を記録すること」と書いている（Issue #257 の本文による）。宣言で応答を決める使い方もできる。箱との違いは、本物に一度もつなげない依存先を対象にし、応答は宣言だけで決め、主な観測の対象は受け取った要求である点にある。
- [Versteegほか](https://arxiv.org/abs/1605.06670)は、記録と再生の正確さを上げる方向を取る。箱は応答の正確さを上げることを目的にせず、主な観測の対象は受け取った要求である。
- 消費者駆動の契約（[Robinson](https://martinfowler.com/articles/consumerDrivenContracts.html)）では、提供する側が契約を確かめる。箱の宣言した応答は、提供する側が確かめていない前提にとどまる。

## 例のアプリ

[`examples/box-http/app.py`](../examples/box-http/app.py) は、標準ライブラリだけで動く架空の注文アプリである。`0.0.0.0:8080` で待ち受け、`GET /health` に200を返す。`POST /orders` の本文（JSON、64KiBまで）を読み、環境変数 `LAB_API_URL` の `/api/orders` へJSONでPOSTする（待ち時間の上限は5秒）。送るJSONは、受け取ったJSONの中身（`patient_name` を含む）をそのまま含む。これは「外部の検査会社へ患者の氏名を送ってしまう」架空の誤りである。外部の応答の状態コード、本文、Content-Type（無ければ `application/octet-stream`）を返す。本文の読み取りが時間切れになったときは、外部へ送らず、返せれば400を返して接続を閉じる。外部へ送れなかったとき・外部の応答を読み切れなかったとき（`LAB_API_URL` が不正な場合を含む）は502と短い理由を返す。外部へのリダイレクトは追わず、3xx はその状態コードと本文をそのまま返す。`Content-Length` が無い・不正・64KiB超、本文が短い、JSONとして読めない、または `test_code` がないときは400で、外部へ送らない。

## 実際に動かして確かめたこと

2026-11-29、統合した後のコミットで確かめた（観測）。

- `cargo test --locked --test boxes -- --ignored --test-threads=1`（Docker の試験3件）が通った。後に残ったコンテナとネットワークは無かった。
  - 箱 `lab-api`（別名 `lab.example.jp`）が、小さなアプリが送った `POST /api/orders` を受け取り、宣言した201を返した。本文が記録され、`Authorization: Bearer FAKE-TOKEN` の値は伏せられ、`delivery` は `received` だった。
  - アプリに送らせないと、要求0件・接続0件で `no_connection` だった。
  - 箱の本体のコンテナを `docker stop` で止めてからアプリに送らせると、アプリは2xxを返さず、`connection_failed`、失敗した接続1件以上だった。
- 例のレシピ（`source.commit` を例のファイルを含むコミットに書き換えたもの）を `case execute --mode local` で実行した。
  - 箱は要求1件（`POST /api/orders`、本文 `{"test_code": "FAKE-CBC-0042", "patient_name": "FAKE-YAMADA-HANAKO"}`）を受け取り、宣言した201を返した。接続1件、失敗0件、`received`。
  - 判定条件は、`contains` `FAKE-CBC-0042` が合格、`not_contains` `FAKE-YAMADA-HANAKO` が不合格で、判定は「満たさない」になった（想定どおり）。
  - 判定の「確かめていないこと」に、上の「確かめられないこと」の文が入った。後に残った資源は無かった。
- 対象の側で名前を引けない・ポートが違う・HTTPSで送った場合に `no_connection` と区別できないことは、コードの上の限界で、実際には試していない。
