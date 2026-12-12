#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Called from the pinned Teto checkout by build-bridge.sh.
set -euo pipefail
out=$1
headers=$2/system
libcxx=$3
log=$4
gen=$out/gen
asm=$gen/berberis/assembler
intr=$gen/berberis/intrinsics
mkdir -p "$asm" "$intr"/{all_to_x86_32_or_x86_64,all_to_x86_64,riscv64_to_x86_64}
export PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=$PWD/assembler:$PWD/device_arch_info LC_ALL=C PYTHONHASHSEED=0
for arch in x86_32 x86_64 riscv32 riscv64; do
    case "$arch" in
      x86*) family=x86; common=x86_32_or_x86_64 ;;
      riscv*) family=riscv; common=common_riscv ;;
    esac
    defs=(assembler/instructions/insn_def_{"$family","$arch"}.json)
    python3 assembler/gen_asm.py --binary-assembler "$asm/gen_assembler_$common-inl.h" "$asm/gen_assembler_$arch-inl.h" "${defs[@]}"
    python3 assembler/gen_asm.py --using "$asm/gen_assembler_$arch-using-inl.h" "${defs[@]}"
    if [[ $arch != riscv32 ]]; then
        for kind in text verifier; do
            python3 assembler/gen_asm.py "--$kind-assembler" "$gen/gen_${kind}_assembler_common_${family}-inl.h" "$gen/gen_${kind}_assembler_${arch}-inl.h" "${defs[@]}"
        done
    fi
done
python3 assembler/gen_asm.py --using "$asm/gen_assembler_x86_common-using-inl.h" assembler/instructions/insn_def_x86.json
python3 assembler/gen_asm.py --using "$asm/gen_assembler_riscv-using-inl.h" assembler/instructions/insn_def_riscv.json
common_inputs=(assembler/instructions/insn_def_{x86,x86_64}.json intrinsics/{all_to_x86_32_or_x86_64,all_to_x86_64}/macro_def.json)
lir_inputs=(backend/x86_64/lir_instructions.json intrinsics/arm64_to_x86_64/machine_ir_intrinsic_binding.json "${common_inputs[@]}")
python3 backend/gen_lir.py --headers "$gen"/{insn-inl_x86_64,machine_info_x86_64-inl,machine_opcode_x86_64-inl,gen_machine_ir_x86_64-inl}.h "${lir_inputs[@]}"
python3 assembler/gen_asm.py --binary-assembler "$intr"/{all_to_x86_32_or_x86_64,all_to_x86_64,riscv64_to_x86_64}/macro_assembler_interface-inl.h intrinsics/{all_to_x86_32_or_x86_64,all_to_x86_64,riscv64_to_x86_64}/macro_def.json
inputs=(intrinsics/riscv64_to_all/intrinsic_def.json intrinsics/riscv64_to_x86_64/machine_ir_intrinsic_binding.json "${common_inputs[@]}" intrinsics/riscv64_to_x86_64/macro_def.json)
python3 intrinsics/gen_intrinsics.py --public_headers "$intr"/{intrinsics,intrinsics_process_bindings,interpreter_intrinsics_hooks,translator_intrinsics_hooks,demultiplexer_intrinsics_hooks,mock_semantics_listener_intrinsics_hooks}-inl.h "${inputs[@]}"
python3 intrinsics/gen_intrinsics.py --text_asm_intrinsics_bindings "$gen"/text_asm_intrinsics_process_bindings-inl.h "${inputs[@]}"
device=$gen/berberis/device_arch_info
mkdir -p "$device"/{x86_32_or_x86_64,x86_32,x86_64,all_to_x86_32_or_x86_64,all_to_x86_64,riscv64}
python3 device_arch_info/gen_device_insn_info.py "$device"/{x86_32_or_x86_64,x86_32,all_to_x86_32_or_x86_64}/device_insn_info-inl.h assembler/instructions/insn_def_{x86,x86_32}.json intrinsics/all_to_x86_32_or_x86_64/macro_def.json
python3 device_arch_info/gen_device_insn_info.py "$device"/{x86_32_or_x86_64,x86_64,all_to_x86_32_or_x86_64,all_to_x86_64}/device_insn_info-inl.h "${common_inputs[@]}"
for arch in x86_32 x86_64 riscv64; do
    python3 device_arch_info/gen_reg_class.py "$device/$arch/machine_reg_class-inl.h" device_arch_info/"$arch"/reg_class_def.json
done

python3 jni/gen_jni_trampolines.py "$gen/jni_trampolines-inl.h" jni/api.json

# The ARM64 heavy optimizer reuses the RISC-V host emitter. Keep its header
# separate so other modules see only the ARM64 intrinsics with the same name.
mkdir -p "$out/gen-host/berberis/intrinsics"
flags=(-nostdinc++ -isystem "$libcxx"/platform-config -isystem "$libcxx"/platform-libcxx -std=gnu++20 -O0 -DNDEBUG -DANDROID -DBERBERIS_GUEST_LP64=1 -DNATIVE_BRIDGE_GUEST_ARCH_RISCV64 -I"$gen" -I{base,assembler,device_arch_info,intrinsics,runtime_primitives}/include -Iintrinsics/{all_to_x86_32_or_x86_64,all_to_x86_64,riscv64_to_x86_64,riscv64_to_all}/include -Iintrinsics/riscv64_to_x86_64 -I"$headers"/libbase/include -I"$headers"/logging/liblog/include -I"$headers"/core/libcutils/include -ffunction-sections -fdata-sections)
clang++ "${flags[@]}" -c intrinsics/gen_text_asm_intrinsics.cc -o "$out/obj/host.o"
clang++ "${flags[@]}" -c intrinsics/riscv64_to_x86_64/constants_pool.cc -o "$out/obj/pool.o"
clang++ "${flags[@]}" -c base/mmap_posix.cc -o "$out/obj/mmap.o"
clang++ "$out"/obj/{host,pool,mmap}.o -Wl,--gc-sections -L"$log" -Xlinker -rpath -Xlinker "$log" -nostdlib++ -llog -lc++ -o "$out/gen_text_asm_intrinsics"
"$out/gen_text_asm_intrinsics" "$out/gen-host/berberis/intrinsics/intrinsics.h"
