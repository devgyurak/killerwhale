# Releases

The work for a version is collected on its own branch, `release/v<version>`. From there it goes to `develop` and then to `main`, each by a pull request, and a tag on `main` publishes it: packages for macOS and Linux, and the site with the lists for apt, dnf, and zypper. It also tells Homebrew, and the AUR once we have an account there. How the packages are made: [packages](design/packages.md).

## Before 0.2.0

The first version with the name Seiren needs these once, before its tag. The program, the packages, and the site already name the new addresses.

1. Set the domain `seiren.dev` for the Worker, next to `killerwhale.devgyurak.com`, which stays.
2. Rename the repository on GitHub to `seiren`. GitHub leads the old address to the new one as long as nobody makes another repository `killerwhale`, so never do. Versions before 0.2.0 look for new ones there.
3. See that the versions are still found: `curl -fsSL https://api.github.com/repos/devgyurak/killerwhale/releases/latest` has to show 0.1.x.

## Steps

1. Get the version ready on `release/v0.2.0`, by a pull request as always: `version` in `Cargo.toml` and `Cargo.lock`, and what `README.md` and the site say about it. Then bring it to `develop`:

   ```bash
   gh pr create --base develop --head release/v0.2.0 --title "Version 0.2.0" --body "Everything for 0.2.0"
   ```

   Wait until all checks on its page are green. GitHub does not wait by itself. Then merge:

   ```bash
   gh pr merge release/v0.2.0 --merge
   ```

2. Open the pull request of the release:

   ```bash
   gh pr create --base main --head develop --title "release: 0.2.0" --body "Version 0.2.0"
   ```

3. Wait until all checks on its page are green. Those of the last push to `develop` are shown there too: when one of them is red, run it again. Then merge with a merge commit:

   ```bash
   gh pr merge develop --merge
   ```

4. Tag that merge:

   ```bash
   git fetch origin && git tag v0.2.0 origin/main && git push origin v0.2.0
   ```

The workflow `release` then runs all tests, builds, signs, publishes the release on GitHub, and puts the site online at [seiren.dev](https://seiren.dev). `killerwhale.devgyurak.com` has to lead to the same Worker, because installations of before 0.2.0 look for new versions there; the job `site` fails when one of the two does not show the version.

- The tag has to be the version, on a commit of `main` that `git log --first-parent main` shows. That is the merge, not the commits that came with it.
- One like `v0.2.0-rc.1` is published as a version to try, and leaves the site as it is.
- The workflow can also be started by hand. Then everything is done up to the checksums, the packages are only attached to its run, and nothing is published. That is the way to try the certificate and the key for Linux. Without that key a key that is thrown away takes its place.

## The branch of the next version

Make it from `develop` once the last version is there:

```bash
git fetch origin && git push origin origin/develop:refs/heads/release/v0.3.0
```

This is the only push such a branch ever gets, and it brings no commit that is not on `develop` already. Then name the new branch in [AGENTS.md](../AGENTS.md), under Commits, by the first pull request into it. A branch of this name cannot be deleted while the rule of the repository covers it.

## When a job fails

"Re-run failed jobs" on the page of the run goes on where it stopped, as long as what it has built is kept: 30 days. After that, or when a job says that the number of an artifact is missing, run all jobs again if nothing was published yet.

When `site` says that, the release is out, and running all jobs again would stop at it. Then put the site online from a checkout of the tag, with a login of wrangler:

```bash
cd site && npm ci --ignore-scripts && npm run build && git rev-parse HEAD > dist/commit.txt &&
  gh release download --pattern package-lists.tar.gz --output /tmp/package-lists.tar.gz --clobber &&
  tar -xzf /tmp/package-lists.tar.gz -C dist &&
  test -s dist/apt/dists/stable/InRelease && test -s dist/rpm/repodata/repomd.xml &&
  npx --no-install wrangler deploy
```

Never leave out the lists, also when only a word of the site changes: a site without them breaks `apt update` for everybody who has added the repository.

The jobs `site` and `listings` of an older release do nothing once there is a newer one.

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

The packages for Linux are signed with a key of our own. Without it there is no release:

| Secret | What it is |
| --- | --- |
| `PACKAGES_KEY` | The secret key, as `gpg --armor --export-secret-keys` writes it, without a password |

Make it once, in a folder of its own, then move the file to where only the maintainer gets to, such as a password manager:

```bash
(
  umask 077
  export GNUPGHOME=$(mktemp -d)
  gpg --batch --passphrase '' --quick-generate-key "Seiren packages" rsa4096 sign never
  gpg --armor --export-secret-keys > ~/seiren-packages.asc
  gh secret set PACKAGES_KEY < ~/seiren-packages.asc
  gpgconf --kill gpg-agent
  rm -r "$GNUPGHOME"
)
```

When it is lost, or somebody else has it, make a new one. From then on apt and zypper refuse updates until the user fetches `seiren.sources` again or trusts the new key, so say so in the release.

`README.md` and the site name our tap for Homebrew, so there is no release without this either, except for versions to try:

| Secret | What it is |
| --- | --- |
| `HOMEBREW_KEY` | A private key for ssh without a password, whose public key is a deploy key of the repository `homebrew-tap` with write access |

Make the repository first:

```bash
gh repo create homebrew-tap --public --add-readme --description "Seiren for Homebrew"
(
  umask 077
  work=$(mktemp -d)
  ssh-keygen -q -t ed25519 -N '' -C "release of Seiren" -f "$work/homebrew"
  gh repo deploy-key add "$work/homebrew.pub" --repo devgyurak/homebrew-tap --title release --allow-write
  gh secret set HOMEBREW_KEY < "$work/homebrew"
  rm -r "$work"
)
```

Without `AUR_KEY` a release leaves out the AUR and says so. Everything else goes on. The AUR has closed its registration more than once in 2026 because of malicious packages, so there is no account yet. When there is one:

1. Use an account that has only this package, because the AUR has no keys for a single one. When somebody else has `seiren-bin` by then, take another name wherever `git grep seiren-bin` finds it. Such a change counts from the next release on: see step 3.
2. Make the key, and set what it prints in the account, under My Account, SSH Public Key:

   ```bash
   (
     umask 077
     work=$(mktemp -d)
     ssh-keygen -q -t ed25519 -N '' -C "release of Seiren" -f "$work/aur"
     gh secret set AUR_KEY < "$work/aur"
     cat "$work/aur.pub"
     rm -r "$work"
   )
   ```

3. The job `listings` of the next release makes the package with its first push. It writes only when GitHub marks its own release as Latest at that moment, so publish one version at a time, and do not expect it from a version to try or a fix for an older one. To take the name at once, run this job of the release that is Latest now again, which GitHub allows for 30 days. That takes only the name this release was made with, because the job runs with the files of its tag. Another name needs a new release that becomes Latest.
4. Only then name `yay -S seiren-bin` in `README.md`, in place of the note that we have none, and set `IN_THE_AUR` in `crates/kw-gui/src/versions.rs`, with which the window names it, too. Before that, somebody else could take the name, and we would send people to their package. In the same change, let `version` in `release.yml` ask for `AUR_KEY` again, and take out what leaves the AUR out. Otherwise a lost key would leave an old version there without an error.

Without these the release is published, but the site stays as it was:

| Secret | What it is |
| --- | --- |
| `CLOUDFLARE_API_TOKEN` | A token of Cloudflare made with the template "Edit Cloudflare Workers", for this account only |
| `CLOUDFLARE_ACCOUNT_ID` | The ID of that account |

The Worker is the one named in `site/wrangler.jsonc`. Its domains, `seiren.dev` and `killerwhale.devgyurak.com`, are set in the dashboard of Cloudflare, under Domains & Routes of the Worker.

Whoever may push a branch can use these secrets, with a workflow they put there. That is only the maintainer. Before others get write access, move the secrets to an environment of the repository that takes only tags named `v*`, and limit with a rule who may make those.
