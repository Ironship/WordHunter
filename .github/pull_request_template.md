## Summary

- What problem does this PR solve for the user?
- What changed, and why this approach?

## Testing

- [ ] `npm run check:frontend`
- [ ] `npm run test:frontend`
- [ ] `cargo test --locked --manifest-path src-tauri/Cargo.toml`
- [ ] Manual verification (platforms/views/themes):

> Per `AGENTS.md`, do not add or modify unit tests unless the maintainer
> explicitly asked for that in this task.

## Checklist

- [ ] Storage/transfer changes preserve atomic writes, journals and merge rules.
- [ ] New UI copy exists in all 10 locales; no accidental copied English.
- [ ] New network egress is disclosed in Settings → Privacy and network / README.
- [ ] Docs/screenshots updated when user-visible behaviour changed.
- [ ] No personal data, API keys or generated artifacts committed.
