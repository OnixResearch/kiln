# Live Mantle canary derivation for Kiln Factory hosts (`kiln mantle build` and
# `kiln-factory-smoke`). Exercises bubblewrap sandboxing, deterministic output
# realization into `/var/lib/kiln-mantle/store`, NAR hashing, and cache-hit replay.
let mantle = import "lib.ncl" in
{
  name = "kiln-mantle-canary",
  builder = "/bin/sh",
  args = [
    "-c",
    "printf 'kiln-mantle-canary=ok\\n' > \"$out\"",
  ],
} | mantle.Derivation
