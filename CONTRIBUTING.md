# Contributing

English · [한국어](CONTRIBUTING.ko.md) <!-- lang-ok -->

Issues are welcome. Pull requests from outside are not accepted: only the maintainer, [@devgyurak](https://github.com/devgyurak), opens them.

## Issues

- **Something is broken**: use the form "Bug report". What you did, what happened, and the version are enough to begin with.
- **Something is missing**: use the form "Idea". Tell what you want to get done, rather than how it should look.
- Look first whether [somebody has written it already](https://github.com/devgyurak/killerwhale/issues?q=is%3Aissue), and add to that.
- English and Korean are both fine.
- Issues are public. Take tokens, prompts, and private code out of logs and pictures.

If you have already written a fix, describe it in the issue. You may keep a fork of your own at any time: the license is [MIT](LICENSE).

## Branches

| Branch | What it is | How something gets there |
| --- | --- | --- |
| `release/v<version>` | A version that is being worked on, such as `release/v0.1.3` | A pull request of the maintainer |
| `develop` | The last version that was finished | A pull request from `release/v<version>` |
| `main` | What was released | A pull request from `develop`, for a release |

Nobody pushes to any of them, the maintainer included: GitHub refuses it. A tag on `main` publishes the release and this version of the [site](https://killerwhale.devgyurak.com). The steps are in [releases](docs/releasing.md), and the rules for the code in [AGENTS.md](AGENTS.md).
