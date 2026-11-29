# 外部依存の代用と箱の提案（Issue #259、親 #255）

読み取ったコードから、外部依存（S3、DynamoDB、Cognito、HTTP）ごとに、レシピへ入れる候補を下書きとして返す。提案は下書きで、人が了承するまでレシピに入れない。画面はまだなく、読取のAPIだけで返す（利用者の判断、2026-11-29）。実装は `src/reader/stand_ins.rs` の `propose`。

## 何を見つけるか

読んだファイルから、S3・DynamoDB・Cognito・HTTPへの接続の記述を探す。見つけた依存ごとに、種類、差し替え方、根拠の行（`path`、`line`）、理由を返す。

## 提案の4つの種類（`kind`）

| kind | 意味 |
| --- | --- |
| `substitute` | 代用する。互換の代用品に置き換えられる（例：S3互換のストレージ。[s3-substitute.md](s3-substitute.md)） |
| `box` | 箱にする。実物を動かさず、決めた応答を返す箱で置き換える（[boxes.md](boxes.md)） |
| `undetermined` | 判断できない。読んだ範囲では決められない |
| `not_proposed` | 提案しない。接続先がコードに直接書かれていて、差し替えられない |

Issueの3つ（代用・箱・判断できない）に `not_proposed` を足した。接続先が直書き（`hardcoded`）のとき、代用や箱を提案しても、コードを変えない限り使われない。「判断できない」と区別せず並べると、人が差し替えられると誤解するので分けた。

## 接続先の差し替え方（`switch.method`）

| method | 意味 |
| --- | --- |
| `sdk_environment` | SDKが読むサービスごとの接続先の環境変数（S3は `AWS_ENDPOINT_URL_S3`、DynamoDBは `AWS_ENDPOINT_URL_DYNAMODB`、Cognitoは `AWS_ENDPOINT_URL_COGNITO_IDENTITY_PROVIDER`）で差し替える見込み。`setting` にその名前を示す |
| `app_setting` | アプリ自身の設定（環境変数など）で差し替える。`setting` に名前を示す |
| `hardcoded` | 接続先がコードに直接書かれている |
| `unknown` | 読んだ範囲では分からない |

コードの中で接続先がどう決まるかを読んで決める。根拠の行は `switch.references` に付く。

### 決め方（実装）

- 読む範囲は、構成の説明（`repository_map` の `signals`）と同じにそろえた。試験のファイルと、`examples`・`fixtures`・`scripts`・`tools`・`cdk` の下は読まない。コメントの中の記述は拾わない。
- AWS SDK（`.client("s3")`・`.resource("dynamodb")`・`S3Client(...)` など）：
  - `endpoint_url=`（JSは `endpoint:`）が無い、または `None`・`undefined` → `sdk_environment`。
  - `endpoint_url=` の値が環境変数の読み出し（`os.environ[...]`・`os.getenv(...)`・`process.env.X`）か、それを代入した変数 → `app_setting`。
  - 文字列のリテラル（それを代入した変数を含む） → `hardcoded`。それ以外 → `unknown`。
- HTTP（`requests`・`httpx`・`urllib.request`・`fetch`・`axios`）：接続先（スキームとホスト）を決める式の先頭で決める。
  - 先頭が環境変数の読み出しか、それを代入した変数（`LAB_API_URL + "/api/orders"`、`f"{os.environ['X']}/p"` など） → `app_setting`。
  - 先頭が文字列のリテラル（後ろに環境変数を足していても、`//ホスト/...` も） → `hardcoded`。固定の接続先は、ホストごとに別の依存にする。
  - `/` 1つで始まるパスはアプリ自身への要求として外部依存にしない。位置引数が無ければ `url=` を読む。
- 提案：
  - S3 は `sdk_environment`・`app_setting` なら `substitute`。
  - DynamoDB・Cognito は代用品が基盤にないので `box`。ただし箱は HTTP で受けて宣言した応答を返すだけで、これらの振る舞いはまねない。
  - HTTP の `app_setting` は `box`。
  - どの技術でも、`hardcoded` は `not_proposed`、`unknown` は `undetermined`。`http://` の固定の接続先も、試験の中で外部の本物の名前を奪うことになるので、箱は提案しない。
- 下書き：
  - S3 のバケット名は、コードの `Bucket="..."` などのリテラルから、決まりに合うものを最大8件拾う。拾えなければ `<bucket>` の穴を入れ、notes に書く。
  - アプリ独自の設定で差し替えるものは、`app_env` に候補の値（例 `{"NOTES_S3_ENDPOINT": "http://s3:5000"}`）を出す。基盤は `AWS_ENDPOINT_URL_S3` などを渡すが、アプリ独自の設定は人がレシピの env に書く必要がある。
  - 箱の `aliases` は空にする。環境変数の値からホスト名は読めないため。

## レシピの下書き（`recipe_draft`）

`containers.substitutes`・`containers.boxes`・`app_env` を持ち、`status` は常に `"draft"`。人が見て了承するまでレシピに入れない。`hardcoded` や `not_proposed` の依存は `substitutes` に入らない。

## APIの使い方

```
POST /api/v1/understand
{"operation":"stand_ins","repository":"owner/repository","commit":"<40桁のコミット>"}
```

先に `read` または `open` で読取記録を保存しておく。サーバーが保存した読取記録を使い、snapshotやfilesの本文は受け付けない（未知の項目として拒否する）。応答は `{"schema_version":1,"snapshot":...,"result":{...}}` で、`result` に `scope`、`dependencies`、`recipe_draft`、`notes` が入る。期限と解析量の上限は他の読取と同じ。

## 限界

- コードからの推定で、実行や通信で観測したものではない。
- 同じファイルの単純な代入しか追わない。別ファイルや計算で決まる接続先は `unknown` になりうる。
- PythonとJavaScript/TypeScriptが中心。ほかの言語は見つけられないことがある。
- SDKの版によっては、環境変数で接続先を差し替えられない。版は確かめていない。
- 読んでいないファイル（読取の範囲外）にある接続は見つけられない。「見つからない」は「ない」ではない。

## 既存の取り組みとの違い

Repo2Run（https://arxiv.org/abs/2502.13681 ）、ExecutionAgent（https://arxiv.org/abs/2412.10133 ）、EnvBench（https://arxiv.org/abs/2503.14443 ）は、依存を入れて動く環境を作ることが中心（Issue #259の本文）。ここでは入れるのではなく、依存を「代用する」「箱にする」「判断できない」と示し、人が了承するまでレシピに入れない。

## 確かめていないこと

- 実在のアプリのコードでの検出の精度。試験は架空の読取記録だけを使う。
- 提案した代用・箱で実際にアプリが動くこと。
- 画面での表示と了承の操作（未実装）。

## 関連

[s3-substitute.md](s3-substitute.md)、[boxes.md](boxes.md)、[fidelity.md](fidelity.md)
