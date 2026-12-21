# 軽量ビルドとデータベース検索

既定のビルドは軽量構成です。PostgreSQL、MySQL、MariaDB、SQLite、MongoDB、Valkeyを検索元として使う場合は、`db-engines` を有効にしてビルドしてください。

| 用途 | ビルド | インストール |
| --- | --- | --- |
| 既定の軽量構成 | `cargo build --release --locked` | `cargo install rustxng --locked` |
| データベース検索も利用 | `cargo build --release --locked --features db-engines` | `cargo install rustxng --locked --features db-engines` |

DBエンジンはどちらの構成でも設定上は既定無効です。既存の設定でDBエンジンを有効にしている場合は、`db-engines` 付きのバイナリを使ってください。SQLiteのビルドには同梱ライブラリをコンパイルするためのCツールチェーンが必要です。

Elasticsearch、Meilisearch、Solr、Recoll、Open Semantic SearchのアダプターはHTTPで接続します。これらは既定のビルドに含まれ、利用するには接続先の設定が必要です。

同梱のロックファイルを使ったLinux x86_64の通常依存（同一パッケージ・バージョンの重複を除く）は、既定で307件、`db-engines` 付きで375件です。

## 過去の測定値

2026-11-17にLinux x86_64とRust 1.100.0で測定した際、リリースバイナリはDBエンジンありで35,813,744バイト、なしで27,300,256バイトでした。サイズはバージョンやビルド環境によって変わります。
