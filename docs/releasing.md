# Releases

A tag on `main` publishes a release, once all tests have passed. How the packages are made: [architecture](architecture.md#packages).

```bash
# After `version` in Cargo.toml (and Cargo.lock) says 0.2.0 and that is on main:
git tag v0.2.0 origin/main && git push origin v0.2.0
```

The tag has to be the version, on a commit of `main` that `git log --first-parent main` shows. Of a branch that was merged with `--no-ff` that is the merge, not its commits. One like `v0.2.0-rc.1` is published as a version to try. The workflow `release` can also be started by hand: then the packages are only attached to its run.

Every package for macOS is signed and approved by Apple (notarized). That needs these secrets in the settings of the repository, under Secrets and variables, Actions. Without them there is no release.

| Secret | What it is |
| --- | --- |
| `MACOS_CERTIFICATE` | A "Developer ID Application" certificate with its private key, exported from Keychain Access as `.p12`, then `base64 -i certificate.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | The password chosen for that export |
| `NOTARY_KEY` | The text of a `.p8` team key of App Store Connect (Users and Access, Integrations) with the role Developer |
| `NOTARY_KEY_ID` | Its key ID |
| `NOTARY_ISSUER` | The issuer ID above the list of keys |

Whoever may push tags can use these secrets. When others get write access, limit who may make tags named `v*` with a rule of the repository.
