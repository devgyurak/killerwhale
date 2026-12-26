# Contributing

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
| `develop` | The next version | A pull request of the maintainer |
| `main` | What was released | A pull request from `develop`, for a release |

Nobody pushes to either of them, the maintainer included: GitHub refuses it. A tag on `main` publishes the release and this version of the [site](https://killerwhale.devgyurak.com). The steps are in [releases](docs/releasing.md), and the rules for the code in [AGENTS.md](AGENTS.md).
