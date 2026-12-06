# Agent Notes

- Use `jj` for version control. Do not edit `flake.lock` manually or push without an explicit request.
- Never run Radicle mutation or publication commands without explicit operator authority.
- No Python or POSIX: zero .py/.sh files, python/sh/bash shebangs, POSIX coreutils, or std::os::unix in portable tools. Use Rust, Nushell (.nu), Nickel, or Nix.
