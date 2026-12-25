# Work of others

- **Orca** (MIT, Copyright (c) 2026 Lovecast Inc., https://github.com/stablyai/orca). Its behavior is the model of this program. Some tests, fixtures, and the drawings of most agent icons come from it.
- **Ghostty** (MIT, Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors, https://github.com/ghostty-org/ghostty). Its terminal library is built into the program, and lines and blocks are joined by its rules.
- **draftsman** (Apache-2.0, Copyright 2026 its author). The class diagram is a port of it to Rust, with changes.
- **Material Icon Theme** (MIT, Copyright (c) 2025 Material Extensions, https://github.com/material-extensions/vscode-material-icon-theme). The icons of files and folders come from it, some with a changed color. Its license is in `assets/licenses`.
- **GPUI** (Apache-2.0) and **gpui-component** (Apache-2.0) draw the window.

- **simdutf** (MIT), **Highway** (BSD-3-Clause), **Wuffs** (MIT), **uucode** (MIT) with data of Unicode, and parts of **Zig** (MIT) come with the terminal library. Their licenses are in `assets/licenses` of the source, and in `THIRD-PARTY.txt` of the package.

The other libraries are listed in `Cargo.lock`. `scripts/package.py` puts the licenses of all that are built in into `THIRD-PARTY.txt` of the package.

The icons of agents show the marks of their owners, only to tell which agent runs in a terminal. Those of files show the marks of languages and tools, only to tell what a file is. killerwhale is not made or endorsed by any of them.

The license of Orca and of Ghostty:

```text
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
