# Contributing to Stream Tube

Thanks for wanting to help. Bug fixes, small improvements and translations are
always welcome. For anything bigger, please open an issue first so we can agree
on the approach before you spend time on it.

## Building

See [Building](README.md#building) in the README. In short: Rust 1.92 or newer,
`libmpv-2.dll` in `third_party/mpv/` on Windows (or libmpv from your package
manager on Linux), then:

```sh
cargo build --release
cargo test --release
```

## Making a change

- **One change per pull request.** A bug fix and an unrelated feature are two PRs.
  Small PRs get reviewed and merged much faster.
- **Run the app and try your change.** Builds and tests passing isn't enough for
  UI or playback changes.
- **Include screenshots** (or a short clip) for anything you can see.
- **Follow the existing style.** Run `cargo fmt`, keep comments short and about
  *why* rather than *what*, and reuse the helpers in `src/ui/widgets.rs` and
  `src/ui/mod.rs` instead of adding new ones that do the same thing.
- **Avoid new dependencies** unless there's no reasonable alternative. If you add
  one, say why in the PR.
- **Keep `Cargo.lock` in the PR** if you changed dependencies; CI builds with `--locked`.

## Translations

The interface text lives in `src/i18n/locales/`, one JSON file per language. Each
key is the English text and each value is its translation. Keep placeholders such
as `{0}` or `{title}` as they are. Text that has no translation shows in English.

To add a language, copy one of the files, translate it, and add the language to
`src/i18n.rs` the way the others are (search it for `Vietnamese` to see each place).
Translators are credited next to their language in the picker (`app_language` in
`src/ui/pages/settings.rs`). Check the result in *Settings → General → App language*.

## Things that won't be merged

- Telemetry, analytics, crash reporting or anything else that sends data
  somewhere new
- Code that's minified, obfuscated or generated without being readable
- Changes to sign-in, cookies or watch-history reporting that send account data
  anywhere other than YouTube
- Large rewrites or reformatting of code you aren't otherwise changing

## Pull request checks

In this fork, branch pushes and pull requests do not start platform builds.
Dispatch the relevant workflow manually from the Actions tab and choose the
branch to validate:

- **Linux** (`linux.yml`) builds the release binary, the `.deb`, `.rpm` and
  AppImage, and checks that the `.deb` installs.
- **Windows** (`windows.yml`) builds and runs the tests. Set the `package`
  input to also build the installer and zip.
- **macOS** (`macos.yml`) builds, tests and packages the hosted arm64 app.
- **macOS Intel (Big Sur)** (`macos-intel.yml`) is the manual fallback for the
  Intel Big Sur build.

Pushing a version tag (`v*`) still runs the Release workflow and its tag and
version guards before it builds the release packages. The automatic Arch Linux
package build is disabled in this fork: `arch-package.yml` stays available for
manual dispatch, but it still needs repair before it gives useful validation.

Upstream may trigger these checks differently; fork-specific trigger changes
should be reviewed separately before upstreaming.

## Reporting bugs

Open an issue with the app version (*Settings → About*), your OS, what you did,
what happened and what you expected. For playback problems, the video link and
the *Stats for nerds* panel (*Shift+I*) help a lot.

## License

By contributing, you agree that your contribution is licensed under the
project's [MIT License](LICENSE).
