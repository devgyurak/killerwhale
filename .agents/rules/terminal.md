---
paths:
  - "crates/*{term,pty,ghostty,vt,session,daemon}*/**"
---

# Terminal, PTY, and Ghostty rules

**PTY**
- Output is a byte stream. UTF-8 characters and escape sequences get split at read boundaries. Parsers must carry state, and convert to strings only when drawing to the screen.
- If the reader is slow, the child process stalls. Define the buffer limit and the overflow behavior.
- Apply size changes to the PTY first and verify `SIGWINCH` delivery. Never send 0×0.
- Start children in a new session (`setsid`) and clean up by process group. The order of EOF and child exit is not defined. Read the remaining output and reap with `wait`.
- Specify the environment variables and fds to pass down. All other fds are `CLOEXEC`.

**Escape sequences**
- Terminal output is untrusted input. Limit the length of titles (OSC 0/2), links (OSC 8), clipboard (OSC 52), and status (OSC 7501), and filter control characters before use. Do not answer clipboard read requests by default.
- Use bracketed paste for multi-line pastes and strip the end sequence (`ESC[201~`) from the body.

**Ghostty**
- Put Ghostty features behind ports in app. core and app must not know about Ghostty, and must build and test in environments without it.
- Use only `libghostty-vt` (`include/ghostty/vt.h`) for embedding. Do not use `include/ghostty.h`; the header says it is internal to the Ghostty macOS app.
- Check version and capabilities at runtime; if missing, show why and fall back.
- Only read the user's Ghostty settings.

**FFI**
- Confine `unsafe` to binding crates and export only safe APIs. Express pointer ownership, lifetime, and thread constraints with types (`Drop`, `!Send`).
- Panics must not cross into callbacks called from C.
