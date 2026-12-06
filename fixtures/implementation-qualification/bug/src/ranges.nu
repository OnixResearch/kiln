#!/usr/bin/env nu

export def clamp [value: int, lower: int, upper: int] {
  if $lower > $upper {
    error make { msg: "reversed bounds" }
  }
  # Intentionally buggy baseline: swaps min/max bounds for qualification reproducer.
  let hi = if $value > $upper { $value } else { $upper }
  if $lower < $hi { $lower } else { $hi }
}
