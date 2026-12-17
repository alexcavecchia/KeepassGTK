# Translations

The source language is **American English**. User-visible strings are wrapped in
`crate::i18n::tr("...")` (static) or `crate::i18n::tr_fmt("...", &[...])`
(formatted with `{}` placeholders). `src/i18n.rs` initializes gettext and falls
back to English whenever a catalog has no translation for a message.

## Current status

| Metric | Value |
| --- | --- |
| Catalog files in `po/` | 211 (`*.po`) |
| Language catalogs (excluding the `C` and `POSIX` meta-catalogs) | **209** |
| Fully translated languages | **2** — `pt` (Portuguese) and `pt_BR` (Brazilian Portuguese) |
| Messages per complete catalog | 707 |
| Template | `po/keepassgtk.pot` |

Every other catalog is an empty template: it declares the language and plural
forms and falls back to English until someone translates it. The 209 catalogs
follow the UTF-8 locales available on a typical Debian/Ubuntu system
(`locale -a`); `scripts/generate-po.py` refreshes existing catalogs and can add
new ones from an optional `/tmp/locales.txt` list.

## How catalogs are built

`build.rs` runs `msgfmt` for every catalog that contains at least one
translation and writes the `.mo` files to `target/release/locale/<lang>/LC_MESSAGES/keepassgtk.mo`.
During development `src/i18n.rs` adds that directory to the gettext search path;
installed packages place the same files under
`/usr/share/locale/<lang>/LC_MESSAGES/`.

Empty catalogs are skipped at build and packaging time, so only the two complete
languages are installed while the other 207 remain available as templates.

### Testing a translation

```sh
LANG=pt_BR.UTF-8 ./target/release/keepassgtk
# or, without a system locale:
LANGUAGE=pt_BR LC_ALL=C.UTF-8 ./target/release/keepassgtk
```

gettext honors `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` and `LANG` in that order of
precedence.

## Adding or updating a translation

### Regenerating the catalogs

`scripts/generate-po.py` scans the Rust sources for fully qualified
`crate::i18n::tr(...)`, `crate::i18n::tr_fmt(...)` and
`crate::i18n::tr_args(...)` calls, rebuilds `po/keepassgtk.pot` and rewrites
`pt`/`pt_BR` from the Portuguese originals kept in the script.

The script refreshes every existing catalog in `po/` so message lists, source
references and timestamps stay current. Existing non-empty translations are
preserved, including translations edited outside the script. If the optional
locale list `/tmp/locales.txt` exists (one locale per line), any additional
languages it names are created as empty templates:

```sh
locale -a | grep -E '\.utf-?8$' > /tmp/locales.txt
./scripts/generate-po.py
```

If a new message has no Portuguese original, the script prints a warning and
leaves it untranslated.

### Translating a new language

1. Pick the template for the language, for example `po/de.po`.
2. Edit the header (`Language`, `Plural-Forms`, `Last-Translator`) and fill the
   `msgstr` of each message.
3. Validate it:

   ```sh
   msgfmt --check -o /dev/null po/de.po
   ```

4. Rebuild. `build.rs` compiles the catalog automatically; the Debian/RPM/Arch
   packages install it and the Flatpak `post-install` step copies it to
   `/app/share/locale`.

### Adding a new string in code

```rust
use crate::i18n;

label.set_text(&i18n::tr("New entry"));
status.set_text(&i18n::tr_fmt("{} of {}", &[done.to_string(), total.to_string()]));
```

`tr` only accepts `&'static str`, so do not pass runtime-built strings. Run
`generate-po.py` afterwards to refresh the template and all catalogs.

## Rules

- Keep the source strings in American English, with sentence case and no
  trailing spaces.
- Keep placeholders (`{}`, `{TOTP}`, HTML tags) exactly as they appear in the
  source string.
- Do not translate system identifiers, D-Bus names, icon names, `otpauth://`
  parameters or file-format keys.
- Empty `msgstr` means "fall back to English", which is preferable to a wrong
  translation.
