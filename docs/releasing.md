# Releases

A pull request from `develop` brings a version to `main`, and a tag there publishes it: packages for macOS and Linux, and the site. How the packages are made: [packages](design/packages.md).

## Steps

1. Get the version ready on `develop`, by a pull request as always: `version` in `Cargo.toml` and `Cargo.lock`, and what `README.md` and the site say about it.
2. Open the pull request of the release, and merge it with a merge commit once CI has passed:

   ```bash
   gh pr create --base main --head develop --title "release: 0.2.0"
   gh pr merge --merge
   ```

3. Tag that merge:

   ```bash
   git fetch origin && git tag v0.2.0 origin/main && git push origin v0.2.0
   ```

The workflow `release` then runs all tests, builds, signs, publishes the release on GitHub, and puts the site online at [killerwhale.devgyurak.com](https://killerwhale.devgyurak.com).

- The tag has to be the version, on a commit of `main` that `git log --first-parent main` shows. That is the merge, not the commits that came with it.
- One like `v0.2.0-rc.1` is published as a version to try, and leaves the site as it is.
- The workflow can also be started by hand. Then the packages are only attached to its run, and nothing is published. That is the way to try the certificate.
- Before the first release, take out what `README.md` and `site/src/pages/` say about there being none.

## Secrets

They are in the settings of the repository, under Secrets and variables, Actions.

Every package for macOS is signed and approved by Apple (notarized). Without these there is no release:

| Secret | What it is |
| --- | --- |
| `MACOS_CERTIFICATE` | A "Developer ID Application" certificate with its private key, exported from Keychain Access as `.p12`, then `base64 -i certificate.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | The password chosen for that export |
| `NOTARY_KEY` | The text of a `.p8` team key of App Store Connect (Users and Access, Integrations) with the role Developer |
| `NOTARY_KEY_ID` | Its key ID |
| `NOTARY_ISSUER` | The issuer ID above the list of keys |

Apple's newer certificates ("G2") last one year, and those of the older authority end on 1 February 2027. Programs that are already signed go on working.

Without these the release is published, but the site stays as it was:

| Secret | What it is |
| --- | --- |
| `CLOUDFLARE_API_TOKEN` | A token of Cloudflare made with the template "Edit Cloudflare Workers", for this account only |
| `CLOUDFLARE_ACCOUNT_ID` | The ID of that account |

The Worker is the one named in `site/wrangler.jsonc`. Its domain is set in the dashboard of Cloudflare, under Domains & Routes of the Worker.

Whoever may push tags can use these secrets. When others get write access, limit who may make tags named `v*` with a rule of the repository.
