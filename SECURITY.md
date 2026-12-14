# セキュリティポリシー / Security Policy

Hayate Library と利用者の安全を守るためのご協力に感謝します。

Thank you for helping keep Hayate Library and its users safe.

## サポート対象のバージョン / Supported versions

セキュリティ修正は最新のリリースに対して提供します。古いバージョンをお使いの場合は、最新版でも再現するかを確認してください。

Security fixes are provided for the latest release. If you are using an older version, please check whether the issue still reproduces with the latest one.

## 脆弱性の報告 / Reporting a vulnerability

脆弱性を見つけた場合は、ほかの利用者を危険にさらさないよう、公開の Issue には書かず、GitHub の [Private vulnerability reporting](https://github.com/hayatedayon/hayate-library/security/advisories/new) から非公開で報告してください。

If you find a vulnerability, please do not open a public issue, so that other users are not put at risk. Use [GitHub private vulnerability reporting](https://github.com/hayatedayon/hayate-library/security/advisories/new) instead.

次のような情報があると確認しやすくなります。 / Details that make a report easier to check:

- 影響と、想定される攻撃の流れ / The impact and how an attacker could exploit it
- 再現手順と、可能であれば再現に使う `metadata.opf` やフォルダ構成 / Steps to reproduce, and the `metadata.opf` or folder layout that triggers it if possible
- 確認したバージョンと OS / The version and operating system you tested

修正版のリリース後、報告者と調整したうえで、報告された脆弱性を GitHub Security Advisory として公開します。クレジットへの掲載を希望される場合は、報告の際にお知らせください。

Once a fixed release is available, the issue is disclosed as a GitHub Security Advisory in coordination with the reporter. If you would like to be credited, please mention it in your report.

## 設計方針 / Design goals

Hayate Library は、ライブラリの中身（書名、説明文、ファイル）を誰でも作れる信頼できないデータとして扱い、細工されたライブラリによって次のことが起きないように設計しています。

Hayate Library treats everything inside a library (titles, descriptions, files) as untrusted, and is designed so that a crafted library cannot cause any of the following.

- 画面でスクリプトが実行される / Script runs in the user interface
- ライブラリのフォルダの外にあるファイルが表示される、または開かれる / A file outside the library folder is displayed or opened
- 本（EPUB・コミック・青空文庫形式のテキスト）ではないファイルが、既定のアプリや Hayate Reader で開かれる / A file that is not a book (EPUB, comic or Aozora Bunko text) is opened with the default application or Hayate Reader
- 他のアプリや Web サイトからアプリを操作できる / Another application or website can control the app
- 細工されたファイルで、アプリが落ちる、またはメモリを使い切って長く止まる / A crafted file crashes the app, or uses up memory and freezes it for a long time

読むものの大きさと個数の上限は、[docs/security.md](docs/security.md) に一覧がある。

The limits on how much the app reads are listed in [docs/en/security.md](docs/en/security.md).

## 検証済みのリリース / Verifying releases

リリースのファイルには、GitHub Actions でビルドしたことを示す署名付きの証明（build provenance）と `SHA256SUMS.txt` を添付しています。

Release files come with signed build provenance from GitHub Actions and a `SHA256SUMS.txt`.

```sh
# チェックサムを確認する（ダウンロードしたファイルと同じフォルダで実行） / Check checksums (run next to the downloaded files)
sha256sum --check --ignore-missing SHA256SUMS.txt

# GitHub Actions でビルドされたことを確認する / Confirm the file was built by GitHub Actions
gh attestation verify hayate-library-0.1.1-linux-x64.deb --repo hayatedayon/hayate-library
```

Windows では `Get-FileHash <ファイル名>` で表示される値を `SHA256SUMS.txt` と比べてください。

On Windows, compare the output of `Get-FileHash <file>` with the entry in `SHA256SUMS.txt`.

SBOM（部品表）も、インストーラと同じ証明で確認できます。リリースの `hayate-library-<版>-<プラットフォーム>.cdx.json` は、そのプラットフォームのインストーラと Portable 版に結び付けた SBOM の証明（`https://cyclonedx.org/bom`）を持ち、SBOM のファイル自体にも build provenance があります。

The SBOM can be checked with the same kind of attestation. The release's `hayate-library-<version>-<platform>.cdx.json` is attested (predicate type `https://cyclonedx.org/bom`) for that platform's installers and portable build, and the SBOM file itself has build provenance.

```sh
# このファイルの SBOM を GitHub Actions が証明していることを確認する / Confirm GitHub Actions attested an SBOM for this file
gh attestation verify hayate-library-0.1.1-linux-x64.deb --repo hayatedayon/hayate-library --predicate-type https://cyclonedx.org/bom

# 添付の SBOM がビルドの成果物であることを確認する / Confirm the attached SBOM is a build output
gh attestation verify hayate-library-0.1.1-linux-x64.cdx.json --repo hayatedayon/hayate-library
```
