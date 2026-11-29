# 外部依存の代用と箱の提案（Issue #259、親 #255）

読み取ったコードから、外部依存（S3、DynamoDB、Cognito、HTTP）ごとに、レシピへ入れる候補を下書きとして返す。提案は下書きで、人が了承するまでレシピに入れない。画面はまだなく、読取のAPIだけで返す（本人の判断、2026-11-29）。実装は `src/reader/stand_ins.rs` の `propose`。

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
| `sdk_environment` | SDKが読む環境変数（例：`AWS_ENDPOINT_URL`）で差し替える |
| `app_setting` | アプリ自身の設定（環境変数など）で差し替える。`setting` に名前を示す |
| `hardcoded` | 接続先がコードに直接書かれている |
| `unknown` | 読んだ範囲では分からない |

コードの中で接続先がどう決まるかを読んで決める。根拠の行は `switch.references` に付く。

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
