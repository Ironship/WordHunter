# Security policy

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them privately
via GitHub Security Advisories on
[Ironship/WordHunter](https://github.com/Ironship/WordHunter/security/advisories/new)
or by contacting the maintainer listed in `README.md`. Include the affected
version, platform, reproduction steps and impact. Please allow a reasonable
window for a fix before public disclosure.

## Security model (what to know)

- **Local loopback bridge.** The desktop UI is served from a loopback HTTP
  server on `127.0.0.1` with a per-launch random port and bearer token. API
  requests require the token and same-origin `Host`/`Origin` checks; responses
  apply a restrictive Content-Security-Policy. Media access uses a scoped
  cookie. Do not expose this server to untrusted networks.
- **Local storage is not encrypted at rest.** Books, vocabulary, preferences
  and optional API keys (DeepL, LM Studio endpoint, AI explanation key) are
  stored as readable YAML/JSON files in the app data directory. Protect the OS
  account and disk yourself; use full-disk encryption where needed. Export
  transfer packages contain the same data in clear text.
- **Durability.** Writes are atomic with backups and recovery journals. The
  Settings recovery panel reports skipped/corrupt records. Always keep your
  own copy of important full transfer packages.
- **External egress is optional and disclosed.** Auto-translation (Google
  Translate public endpoint by default, DeepL or an OpenAI-compatible endpoint
  if configured), Edge Neural TTS, dictionary/YouGlish lookups, AI
  explanations, YouTube caption downloads (via `yt-dlp`), online catalog
  searches and GitHub update checks contact the respective third parties only
  when used/enabled. On first launch a privacy banner offers an offline preset
  that disables online translation, Edge TTS, automatic speech and startup
  update checks. Startup update checks wait for that choice. See README
  "Privacy and network".
- **Imports.** Imported text/EPUB/PDF/MOBI files and YouTube captions are
  untrusted input. HTML is escaped when rendered; rendered book content must
  stay text, not executable markup.
- **Dependencies.** Rust dependency license texts are generated into
  `THIRD-PARTY-LICENSES.html`; frontend assets are built locally with pinned
  npm packages. CI workflows pin third-party Actions to commit SHAs.

## Supported versions

Security fixes target the latest stable release and the current beta branch.
Older releases receive fixes only when backported explicitly.
