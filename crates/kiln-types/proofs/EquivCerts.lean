-- Auto-generated Lean 4 equivalence proof bundle synthesized by `vein --find-algo-equiv`.
import Std.Tactic.BVDecide

set_option linter.unusedVariables false

-- audit-vein-fixpoint/crates/kiln-types/src/lib.rs:1 is_canonical_blake3_hex ≡ audit-vein-fixpoint/crates/kiln-adapter-basalt/src/generation_seal.rs:1600 is_canonical_blake3_hex
namespace VeinEquiv_001_is_canonical_blake3_hex_is_canonical_blake3_hex

def __vein_left (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8))))))))

def __vein_right (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8))))))))

theorem vein_equiv_is_canonical_blake3_hex_is_canonical_blake3_hex (arg_0 : (List UInt8)) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  all_goals
    solve
    | with_reducible rfl
    | grind
    | decide
    | omega
    | simp
    | bv_decide (config := { acNf := true })
    | bv_decide
    | ac_rfl
    | rfl
    | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
    | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_001_is_canonical_blake3_hex_is_canonical_blake3_hex

-- audit-vein-fixpoint/crates/kiln-types/src/lib.rs:1 is_canonical_blake3_hex ≡ audit-vein-fixpoint/crates/kiln-adapter-basalt/src/policy_rebase.rs:729 is_canonical_blake3_hex
namespace VeinEquiv_002_is_canonical_blake3_hex_is_canonical_blake3_hex

def __vein_left (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8))))))))

def __vein_right (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8))))))))

theorem vein_equiv_is_canonical_blake3_hex_is_canonical_blake3_hex (arg_0 : (List UInt8)) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  all_goals
    solve
    | with_reducible rfl
    | grind
    | decide
    | omega
    | simp
    | bv_decide (config := { acNf := true })
    | bv_decide
    | ac_rfl
    | rfl
    | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
    | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_002_is_canonical_blake3_hex_is_canonical_blake3_hex

-- audit-vein-fixpoint/crates/kiln-types/src/lib.rs:1 is_canonical_blake3_hex ≡ audit-vein-fixpoint/crates/kiln-adapter-mantle/src/commit_derivation.rs:30 is_canonical_blake3_hex
namespace VeinEquiv_003_is_canonical_blake3_hex_is_canonical_blake3_hex

def __vein_left (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8))))))))

def __vein_right (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => (let __vein_m0 : UInt8 := byte; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8)))) then true else false)))))

theorem vein_equiv_is_canonical_blake3_hex_is_canonical_blake3_hex (arg_0 : (List UInt8)) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  all_goals try rw [show (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8)))))) = (fun byte : UInt8 => (let __vein_m0 : UInt8 := byte; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8)))) then true else false))) by funext __vein_x; first | (revert __vein_x; decide) | grind | bv_decide (config := { acNf := true }) | bv_decide | decide]
  all_goals
    solve
    | with_reducible rfl
    | grind
    | decide
    | omega
    | simp
    | bv_decide (config := { acNf := true })
    | bv_decide
    | ac_rfl
    | rfl
    | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
    | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_003_is_canonical_blake3_hex_is_canonical_blake3_hex

-- audit-vein-fixpoint/crates/kiln-types/src/lib.rs:1 is_canonical_blake3_hex ≡ audit-vein-fixpoint/crates/kiln-ci-core/src/replay_train.rs:52 is_canonical_blake3_hex
namespace VeinEquiv_004_is_canonical_blake3_hex_is_canonical_blake3_hex

def __vein_left (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8))))))))

def __vein_right (value : (List UInt8)) : Bool :=
  ((((value).length.toUInt64) == (64 : UInt64)) && ((value).all (fun byte : UInt8 => (let __vein_m0 : UInt8 := byte; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8)))) then true else false)))))

theorem vein_equiv_is_canonical_blake3_hex_is_canonical_blake3_hex (arg_0 : (List UInt8)) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  all_goals try rw [show (fun byte : UInt8 => ((let __vein_ch0 : UInt8 := byte; ((__vein_ch0 >= (48 : UInt8)) && (__vein_ch0 <= (57 : UInt8)))) || (let __vein_r1 : UInt8 := byte; ((__vein_r1 >= (97 : UInt8)) && (__vein_r1 <= (102 : UInt8)))))) = (fun byte : UInt8 => (let __vein_m0 : UInt8 := byte; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8)))) then true else false))) by funext __vein_x; first | (revert __vein_x; decide) | grind | bv_decide (config := { acNf := true }) | bv_decide | decide]
  all_goals
    solve
    | with_reducible rfl
    | grind
    | decide
    | omega
    | simp
    | bv_decide (config := { acNf := true })
    | bv_decide
    | ac_rfl
    | rfl
    | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
    | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_004_is_canonical_blake3_hex_is_canonical_blake3_hex

-- audit-vein-fixpoint/crates/kiln-types/src/lib.rs:1 decode_lower_hex_nibble ≡ audit-vein-fixpoint/crates/kiln-adapter-mantle/src/cas_transfer.rs:1019 decode_lower_hex_nibble
namespace VeinEquiv_005_decode_lower_hex_nibble_decode_lower_hex_nibble

def __vein_left (byte : UInt8) : (Option UInt8) :=
  (let __vein_m0 : UInt8 := byte; (if ((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) then (Option.some (let __vein_a1 : UInt8 := byte; let __vein_b2 : UInt8 := (48 : UInt8); if (__vein_a1 < __vein_b2) then (0 : UInt8) else (__vein_a1 - __vein_b2))) else (if ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8))) then (Option.some (let __vein_a5 : UInt8 := (let __vein_a3 : UInt8 := byte; let __vein_b4 : UInt8 := (97 : UInt8); if (__vein_a3 < __vein_b4) then (0 : UInt8) else (__vein_a3 - __vein_b4)); let __vein_b6 : UInt8 := (10 : UInt8); let __vein_s7 : UInt8 := (__vein_a5 + __vein_b6); if (__vein_s7 < __vein_a5) then (255 : UInt8) else __vein_s7)) else (Option.none : (Option UInt8)))))

def __vein_right (byte : UInt8) : (Option UInt8) :=
  (let __vein_m0 : UInt8 := byte; (if ((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) then (Option.some (let __vein_a1 : UInt8 := byte; let __vein_b2 : UInt8 := (48 : UInt8); if (__vein_a1 < __vein_b2) then (0 : UInt8) else (__vein_a1 - __vein_b2))) else (if ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8))) then (Option.some (let __vein_a5 : UInt8 := (let __vein_a3 : UInt8 := byte; let __vein_b4 : UInt8 := (97 : UInt8); if (__vein_a3 < __vein_b4) then (0 : UInt8) else (__vein_a3 - __vein_b4)); let __vein_b6 : UInt8 := (10 : UInt8); let __vein_s7 : UInt8 := (__vein_a5 + __vein_b6); if (__vein_s7 < __vein_a5) then (255 : UInt8) else __vein_s7)) else (Option.none : (Option UInt8)))))

theorem vein_equiv_decode_lower_hex_nibble_decode_lower_hex_nibble (arg_0 : UInt8) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl
  | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
  | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_005_decode_lower_hex_nibble_decode_lower_hex_nibble

-- audit-vein-fixpoint/crates/kiln-types/src/lib.rs:1 decode_lower_hex_nibble ≡ audit-vein-fixpoint/crates/kiln-forge-shell/src/lib.rs:466 hex_digit
namespace VeinEquiv_006_decode_lower_hex_nibble_hex_digit

def __vein_left (byte : UInt8) : (Option UInt8) :=
  (let __vein_m0 : UInt8 := byte; (if ((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) then (Option.some (let __vein_a1 : UInt8 := byte; let __vein_b2 : UInt8 := (48 : UInt8); if (__vein_a1 < __vein_b2) then (0 : UInt8) else (__vein_a1 - __vein_b2))) else (if ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8))) then (Option.some (let __vein_a5 : UInt8 := (let __vein_a3 : UInt8 := byte; let __vein_b4 : UInt8 := (97 : UInt8); if (__vein_a3 < __vein_b4) then (0 : UInt8) else (__vein_a3 - __vein_b4)); let __vein_b6 : UInt8 := (10 : UInt8); let __vein_s7 : UInt8 := (__vein_a5 + __vein_b6); if (__vein_s7 < __vein_a5) then (255 : UInt8) else __vein_s7)) else (Option.none : (Option UInt8)))))

def __vein_right (byte : UInt8) : (Option UInt8) :=
  (let __vein_m0 : UInt8 := byte; (if ((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) then (Option.some (let __vein_a1 : UInt8 := byte; let __vein_b2 : UInt8 := (48 : UInt8); if (__vein_a1 < __vein_b2) then (0 : UInt8) else (__vein_a1 - __vein_b2))) else (if ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (102 : UInt8))) then (Option.some (let __vein_a5 : UInt8 := (let __vein_a3 : UInt8 := byte; let __vein_b4 : UInt8 := (97 : UInt8); if (__vein_a3 < __vein_b4) then (0 : UInt8) else (__vein_a3 - __vein_b4)); let __vein_b6 : UInt8 := (10 : UInt8); let __vein_s7 : UInt8 := (__vein_a5 + __vein_b6); if (__vein_s7 < __vein_a5) then (255 : UInt8) else __vein_s7)) else (Option.none : (Option UInt8)))))

theorem vein_equiv_decode_lower_hex_nibble_hex_digit (arg_0 : UInt8) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl
  | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
  | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_006_decode_lower_hex_nibble_hex_digit

-- kiln/crates/kiln-types/src/lib.rs:1 text_bound ≡ kiln/crates/kiln-adapter-http-observe/src/request.rs:457 bound
namespace VeinEquiv_001_text_bound_bound

def __vein_left (value : UInt64) : UInt64 :=
  (match (let __vein_tf0 : UInt64 := value; (Except.ok __vein_tf0 : (Except Unit UInt64))) with | Except.ok __vein_v1 => __vein_v1 | Except.error _ => (18446744073709551615 : UInt64))

def __vein_right (value : UInt64) : UInt64 :=
  (match (let __vein_tf0 : UInt64 := value; (Except.ok __vein_tf0 : (Except Unit UInt64))) with | Except.ok __vein_v1 => __vein_v1 | Except.error _ => (18446744073709551615 : UInt64))

theorem vein_equiv_text_bound_bound (arg_0 : UInt64) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl

end VeinEquiv_001_text_bound_bound

-- kiln/crates/kiln-types/src/lib.rs:1 text_bound ≡ kiln/crates/kiln-ci-core/src/ci_scheduler/step_logs.rs:1219 usize_of
namespace VeinEquiv_002_text_bound_usize_of

def __vein_left (value : UInt64) : UInt64 :=
  (match (let __vein_tf0 : UInt64 := value; (Except.ok __vein_tf0 : (Except Unit UInt64))) with | Except.ok __vein_v1 => __vein_v1 | Except.error _ => (18446744073709551615 : UInt64))

def __vein_right (value : UInt64) : UInt64 :=
  (match (let __vein_tf0 : UInt64 := value; (Except.ok __vein_tf0 : (Except Unit UInt64))) with | Except.ok __vein_v1 => __vein_v1 | Except.error _ => (18446744073709551615 : UInt64))

theorem vein_equiv_text_bound_usize_of (arg_0 : UInt64) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl

end VeinEquiv_002_text_bound_usize_of

-- kiln/crates/kiln-types/src/lib.rs:1 text_bound ≡ kiln/crates/kiln-observe-core/src/profile.rs:200 text_bound
namespace VeinEquiv_003_text_bound_text_bound

def __vein_left (value : UInt64) : UInt64 :=
  (match (let __vein_tf0 : UInt64 := value; (Except.ok __vein_tf0 : (Except Unit UInt64))) with | Except.ok __vein_v1 => __vein_v1 | Except.error _ => (18446744073709551615 : UInt64))

def __vein_right (value : UInt64) : UInt64 :=
  (match (let __vein_tf0 : UInt64 := value; (Except.ok __vein_tf0 : (Except Unit UInt64))) with | Except.ok __vein_v1 => __vein_v1 | Except.error _ => (18446744073709551615 : UInt64))

theorem vein_equiv_text_bound_text_bound (arg_0 : UInt64) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl

end VeinEquiv_003_text_bound_text_bound

-- kiln/crates/kiln-types/src/lib.rs:1 is_nix_base32_byte ≡ kiln/crates/kiln-adapter-mantle/src/cas_transfer.rs:1342 is_nix_base32_byte
namespace VeinEquiv_004_is_nix_base32_byte_is_nix_base32_byte

def __vein_left (b : UInt8) : Bool :=
  (let __vein_m0 : UInt8 := b; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (100 : UInt8))) || ((__vein_m0 >= (102 : UInt8)) && (__vein_m0 <= (110 : UInt8))) || ((__vein_m0 >= (112 : UInt8)) && (__vein_m0 <= (115 : UInt8))) || ((__vein_m0 >= (118 : UInt8)) && (__vein_m0 <= (122 : UInt8)))) then true else false))

def __vein_right (byte : UInt8) : Bool :=
  (let __vein_m0 : UInt8 := byte; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (100 : UInt8))) || ((__vein_m0 >= (102 : UInt8)) && (__vein_m0 <= (110 : UInt8))) || ((__vein_m0 >= (112 : UInt8)) && (__vein_m0 <= (115 : UInt8))) || ((__vein_m0 >= (118 : UInt8)) && (__vein_m0 <= (122 : UInt8)))) then true else false))

theorem vein_equiv_is_nix_base32_byte_is_nix_base32_byte (arg_0 : UInt8) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl

end VeinEquiv_004_is_nix_base32_byte_is_nix_base32_byte

-- kiln/crates/kiln-types/src/lib.rs:1 is_nix_base32_byte ≡ kiln/crates/onix-fleet-wire-core/src/store_path.rs:170 is_nix_base32_byte
namespace VeinEquiv_005_is_nix_base32_byte_is_nix_base32_byte

def __vein_left (b : UInt8) : Bool :=
  (let __vein_m0 : UInt8 := b; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (100 : UInt8))) || ((__vein_m0 >= (102 : UInt8)) && (__vein_m0 <= (110 : UInt8))) || ((__vein_m0 >= (112 : UInt8)) && (__vein_m0 <= (115 : UInt8))) || ((__vein_m0 >= (118 : UInt8)) && (__vein_m0 <= (122 : UInt8)))) then true else false))

def __vein_right (b : UInt8) : Bool :=
  (let __vein_m0 : UInt8 := b; (if (((__vein_m0 >= (48 : UInt8)) && (__vein_m0 <= (57 : UInt8))) || ((__vein_m0 >= (97 : UInt8)) && (__vein_m0 <= (100 : UInt8))) || ((__vein_m0 >= (102 : UInt8)) && (__vein_m0 <= (110 : UInt8))) || ((__vein_m0 >= (112 : UInt8)) && (__vein_m0 <= (115 : UInt8))) || ((__vein_m0 >= (118 : UInt8)) && (__vein_m0 <= (122 : UInt8)))) then true else false))

theorem vein_equiv_is_nix_base32_byte_is_nix_base32_byte (arg_0 : UInt8) :
    __vein_left arg_0 = __vein_right arg_0 := by
  unfold __vein_left __vein_right
  solve
  | with_reducible rfl
  | grind
  | decide
  | omega
  | simp
  | bv_decide (config := { acNf := true })
  | bv_decide
  | ac_rfl
  | rfl

end VeinEquiv_005_is_nix_base32_byte_is_nix_base32_byte

-- kiln/crates/kiln-types/src/lib.rs:1 require ≡ kiln/crates/kiln-adapter-animus/src/lib.rs:265 require
namespace VeinEquiv_006_require_require

def __vein_left (condition : Bool) (refusal : (List UInt8)) : (Except (List UInt8) Unit) :=
  (if condition then (Except.ok Unit.unit : (Except (List UInt8) Unit)) else (Except.error refusal : (Except (List UInt8) Unit)))

def __vein_right (condition : Bool) (refusal : (List UInt8)) : (Except (List UInt8) Unit) :=
  (if condition then (Except.ok Unit.unit : (Except (List UInt8) Unit)) else (Except.error refusal : (Except (List UInt8) Unit)))

theorem vein_equiv_require_require (arg_0 : Bool) (arg_1 : (List UInt8)) :
    __vein_left arg_0 arg_1 = __vein_right arg_0 arg_1 := by
  unfold __vein_left __vein_right
  rcases arg_0 with (_ | _)
  all_goals
    solve
    | with_reducible rfl
    | grind
    | decide
    | omega
    | simp
    | bv_decide (config := { acNf := true })
    | bv_decide
    | ac_rfl
    | rfl
    | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
    | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_006_require_require

-- kiln/crates/kiln-types/src/lib.rs:1 require ≡ kiln/crates/kiln-adapter-lattice/src/compute_inventory.rs:242 require
namespace VeinEquiv_007_require_require

def __vein_left (condition : Bool) (refusal : (List UInt8)) : (Except (List UInt8) Unit) :=
  (if condition then (Except.ok Unit.unit : (Except (List UInt8) Unit)) else (Except.error refusal : (Except (List UInt8) Unit)))

def __vein_right (condition : Bool) (refusal : (List UInt8)) : (Except (List UInt8) Unit) :=
  (if condition then (Except.ok Unit.unit : (Except (List UInt8) Unit)) else (Except.error refusal : (Except (List UInt8) Unit)))

theorem vein_equiv_require_require (arg_0 : Bool) (arg_1 : (List UInt8)) :
    __vein_left arg_0 arg_1 = __vein_right arg_0 arg_1 := by
  unfold __vein_left __vein_right
  rcases arg_0 with (_ | _)
  all_goals
    solve
    | with_reducible rfl
    | grind
    | decide
    | omega
    | simp
    | bv_decide (config := { acNf := true })
    | bv_decide
    | ac_rfl
    | rfl
    | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl)
    | (try dsimp only; repeat split; all_goals solve | solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl | (exfalso; solve | grind | omega | bv_decide (config := { acNf := true }) | bv_decide) | (repeat (first | apply congrArg Option.some | apply congrArg Except.ok | apply congrArg Except.error | apply congrArg₂ Prod.mk); try congr 1; all_goals solve | with_reducible rfl | grind | decide | omega | simp | bv_decide (config := { acNf := true }) | bv_decide | ac_rfl | rfl))

end VeinEquiv_007_require_require
