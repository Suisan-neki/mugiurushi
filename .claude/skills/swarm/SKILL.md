---
name: swarm
description: 1つの開発の依頼を、担当のパスが重ならないタスクに分け、Claude の実装役を作業ツリーごとに並列で動かし、Codex（OpenAI）に差分をレビューさせ、決定論的な試験を繰り返してから統合する。利用者が /swarm と打ったとき、または複数のエージェントで分担して実装するよう頼んだときに使う。
---

# /swarm

依頼（`/swarm` の後ろの文）を、次の順で進める。まとめ役はこの会話のエージェント自身である。

道具は `node tools/swarm/swarm.mjs` で、記録は `.swarm/runs/<run>/` に置く（git の管理外）。

## 1. 計画を立てる

- `AGENTS.md` と、依頼に関係するコード・試験・資料を読む。
- 依頼をタスクに分ける。タスクは最大8件。分け方の決まりは次のとおり。
  - run と task の ID は、英小文字・数字・ハイフンで、ハイフンを続けて書かない（作業ツリーの名前 `<run>--<task>` の区切りに使うため）。
  - **担当（owns）が重ならない**ようにする。`dir/`（そのディレクトリの下すべて）か、ファイルの相対パスで書き、ワイルドカードは使わない。`src/lib.rs` のように複数のタスクが触りたいファイルは、1つのタスクに持たせるか、まとめ役が統合の後に変える。
  - **層の境界で分ける**。読取、実行、保存、HTTP、画面の責務を混ぜない（`AGENTS.md` の「設計」）。タスクどうしが受け渡す型や関数は、`interfaces` に先に書く。
  - **新しいモジュール間の依存**は、要るものだけを `allowed_new_dependencies` に `[依存元, 依存先]`（`src/` 直下の名前）で宣言する。宣言のない新しい依存は verify で止まる。
  - **試験（checks）**は、ネットワーク・Docker・今の時刻・乱数に頼らない、タスクの範囲の速いコマンドにする（例：`cargo test --locked --test <名前>`、`node --test <ファイル>`）。verify はこれを2回実行し、結果が違えば止める。
- 計画を、スクラッチパッドなど `.swarm/` の外に JSON で書く。形は次のとおり。

```json
{
  "run": "s3-substitute",
  "goal": "S3を仮想S3で代用し、保存されたオブジェクトを観測する（#256）",
  "tasks": [
    {
      "id": "recipe",
      "title": "レシピの substitutes の型と検査",
      "owns": ["src/substitute.rs", "tests/substitute.rs"],
      "depends_on": [],
      "interfaces": "pub struct Substitute { kind, service, buckets } と validate(&Recipe)",
      "allowed_new_dependencies": [["substitute", "execution"]],
      "checks": ["cargo test --locked --test substitute"]
    }
  ]
}
```

- `node tools/swarm/swarm.mjs check-plan <ファイル>` で検査する。
- 計画（タスク、担当、依存、試験）と、見込みの費用（実装役の数、Codex のレビューの回数）を利用者に示し、**了承を得てから**次へ進む。

## 2. 作業ツリーを用意する

- 作業ツリーに、コミットしていない変更がないことを確かめる。
- `node tools/swarm/swarm.mjs prepare <ファイル>` を実行する。
  - 基準の版（いまの HEAD）から、タスクごとに `.swarm/worktrees/<run>--<task>/` とブランチ `swarm/<run>/<task>` を作る。
  - 計画を `.swarm/runs/<run>/plan.json` に写す。
- 以後、`.swarm/` の下は Edit・Write では書けない（フック `tools/swarm/guard.mjs`）。

## 3. 実装役を動かす

- 依存のないタスクから、`swarm-implementer` のサブエージェントを**並列に**起動する（Agent ツール、`subagent_type: "swarm-implementer"`）。`isolation` は指定しない（作業ツリーは prepare が作ったものを使う）。
- 依存のあるタスクは、依存先のタスクが verify を通ってから起動する。依存先の変更を取り込む必要があるときは、実装役に `git -C <作業ツリー> merge swarm/<run>/<依存先>` を指示する。verify は、依存先が検証した版とモードも内容も同じファイルを「依存先から取り込んだ変更」として分ける。取り込んだ依存先のファイルを書き換えたり、実行権限を変えたり、基準の版へ戻したりすると、担当の外の変更になる。
- 起動するときに渡すもの：
  - run と task の ID
  - 作業ツリーの絶対パス
  - タスクの説明、owns、interfaces、checks
  - 関係するコードの場所
- 実装役が担当の外の変更を求めてきたら、計画を見直す。勝手に担当を広げない。

## 4. 確かめる

各タスクが終わったら、まとめ役が次の2つを実行する。

1. `node tools/swarm/swarm.mjs verify <run> <task>`
   - 担当の外の変更、宣言のない新しい依存、試験の失敗、実行ごとに違う結果のどれかがあれば通らない。
   - 通らなければ、理由を付けて実装役に直させる（SendMessage）。
2. `node tools/swarm/swarm.mjs review <run> <task>`
   - タスクの差分を Codex（`.claude/swarm/config.json` の model）に送る。`.env`、鍵のファイル、`data/` などは送らない。
   - 指摘は、まとめ役が差分と照らして本当かを確かめる。high と medium で本当のものは直させ、verify と review をやり直す。low は記録に残す。

## 5. 統合する

- 全タスクが verify を通ったら、`node tools/swarm/swarm.mjs integrate <run>` を実行する。
  - 基準の版から `swarm/<run>/_integration` を作り、依存の順にマージする。
  - `.claude/swarm/config.json` の `integrate_checks`（cargo fmt・check・clippy・test、npm の typecheck・lint など）を2回実行する。
- 衝突したり、試験が通らなかったりしたら、原因のタスクを直し、verify を通してから、同じ run で integrate をやり直す（統合のブランチは毎回作り直す）。
- 統合できたら、integration のブランチから、いつもの手順（作業用ブランチへのプッシュ、下書きのPR）で出す。main へ直接マージしない。

## 6. 報告する

利用者に、次を分けて伝える。

- タスクごとの、変えたファイル、verify の結果、Codex の指摘と対応
- 統合の結果
- 実行しなかった試験と、確かめていないこと

後片付けは `node tools/swarm/swarm.mjs clean <run>`。PR を出した後か、利用者が求めたときに行う。

## 限界

- フックが止めるのは Edit・Write・NotebookEdit だけである。Bash で書いた変更はその場では止まらず、verify で見つかる。
- 新しい依存の検査は、Rust の `crate::<モジュール>` の参照だけを見る。JavaScript の import と、Rust の `super::` や完全修飾でない参照は見ない。
- 試験を2回実行して結果がそろっても、決定論的であることの証明にはならない。2回とも同じに出る非決定性は見つからない。
- Codex のレビューは、差分を `max_diff_bytes` で切る。切ったときは記録に残る。
