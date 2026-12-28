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
