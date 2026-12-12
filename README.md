# dokohon

画面上の英語テキストを範囲選択すると、OCR（Windows 標準）→ Gemini 翻訳の結果をその場に日本語で重ねて表示する、Windows 用の常駐ツールです。Win32 API のみで作っています（GUI フレームワークなし）。

## 起動

`target\release\dokohon.exe` を実行します。ウィンドウは表示されず、タスクトレイにアイコンが入って常駐します。
終了するにはトレイアイコンを右クリックして「終了」を選びます（2 重起動はできません）。

```bat
cargo build --release
target\release\dokohon.exe
```

## 初期設定（API キー）

1. Google AI Studio で、dokohon 専用の Gemini API キーを発行します（既存の Google プロジェクトと同じプロジェクト内で発行してください）。
2. 初回起動で `%APPDATA%\dokohon\config.toml` が自動的に作成されるので、`api_key` にキーを貼り付けます。すでにある config.toml を書き換えることはありません。
3. dokohon を起動し直します。

キーを設定しなくても `mock_translate = true` にすれば、翻訳結果がダミー文字列になるだけで一通りの流れを確認できます。

## 使い方

1. ホットキー（初期値 `Ctrl+PrintScreen`）を押す。画面が暗くなります。
2. 読みたい英語の範囲をドラッグで囲みます。
3. 選択範囲の上に黒いオーバーレイが表示され、翻訳が順次流れ込んで表示されます。
4. オーバーレイをクリックすると、表示中の全文をクリップボードにコピーします（ウィンドウは開いたまま）。
5. `Esc` でオーバーレイを閉じます。範囲選択中なら `Esc` か右クリックで選択をキャンセルします。

## 設定（`%APPDATA%\dokohon\config.toml`）

| 項目 | 初期値 | 説明 |
| --- | --- | --- |
| `api_key` | `""` | Gemini API キー。空だと翻訳はエラーになります |
| `model` | `"gemini-3.5-flash-lite"` | Gemini のモデル名 |
| `hotkey` | `"Ctrl+PrintScreen"` | 範囲選択を始めるホットキー。`Ctrl` `Alt` `Shift` `Win` とキー1つを `+` でつなぎます（例: `Alt+Q`、`Ctrl+F9`） |
| `mock_translate` | `false` | `true` にすると API を呼ばずダミーの翻訳文を返します |

書式は `config.example.toml` と同じです。設定は起動時に読み込むので、変更したら起動し直してください。

ホットキーが他のアプリ（スクリーンショットツールなど）に登録済みだと dokohon では使えません。その場合はログに
`hotkey ... could not be registered` と出るので、別の組み合わせに変更してください。

## ログ

`%APPDATA%\dokohon\dokohon.log` に `時:分:秒 内容` の形式で記録されます（起動、ホットキーの登録結果、翻訳の開始・成功・失敗）。認識したテキストや API キーは書き出しません。

## 制限・注意

- `Esc` で閉じるには、結果オーバーレイがアクティブ（前面）になっている必要があります。他のウィンドウをクリックするとそちらにフォーカスが移ります。
- 排他的フルスクリーンのゲーム画面はキャプチャできない場合があります。
- 実際の Gemini 翻訳は、API キーを設定するまで動作確認できていません（`mock_translate = true` ならキーなしで流れを確認できます）。
- オーバーレイは常に最前面に表示されます。他のアプリに切り替えても閉じるまでは残ります。
- 画面の拡大率が 100% 以外の環境では、見た目（オーバーレイの文字など）は 100% 相当の寸法で描画され、少しぼやけます。キャプチャ自体は画面の実解像度で行われます。
- マルチモニターでモニターごとに拡大率が異なる環境は未確認です。

## 注意（初回）

Sonoba が起動している間は、Ctrl+PrintScreen を Sonoba が使っているため dokohon のホットキーが登録できません（ログに hotkey ... could not be registered と出ます）。Sonoba を終了するか、%APPDATA%\dokohon\config.toml の hotkey を空いている組み合わせ（例: Ctrl+Alt+T）に変えて再起動してください。

## ライセンス

MIT License（`LICENSE` ファイル参照）

