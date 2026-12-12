// SPDX-License-Identifier: Apache-2.0
// Teto A13 v1.0.0, ARM64 guest Bionic only. A record is a file offset,
// the original instruction, and its API 33 equivalent. The port already
// reads and clears current_dlerror at 240, but its writers still use the
// newer pthread_internal_t. Keep the whole 512-byte buffer at [248,760).
.text
.equ current_dlerror, 240
.equ dlerror_buffer, current_dlerror + 8

.macro message addr, base, result
    .word \addr
    add \result, \base, #256
    add \result, \base, #dlerror_buffer
.endm
.macro publish addr, result
    .word \addr
    str \result, [x9, #248]
    str \result, [x9, #current_dlerror]
.endm
.macro prefix addr
    .word \addr
    str x10, [x8, #256]
    str x10, [x8, #dlerror_buffer]
.endm
// SIMD stores use the adjusted buffer pointer in x20. The buffer offset
// in the API 33 struct is not a multiple of the SIMD register width.
.macro prefix32 addr
    .word \addr
    stp q0, q1, [x9, #256]
    stp q0, q1, [x20]
.endm
.macro prefix40 addr
    prefix32 \addr
    .word \addr + 4
    str x8, [x9, #288]
    str x8, [x20, #32]
.endm

// dlopen_ext
message 0x7512c, x8, x20
prefix  0x75138
publish 0x75164, x20
// dlsym_impl including dlvsym
message 0x75228, x8, x19
publish 0x75240, x19
// dlclose
message 0x7533c, x8, x20
prefix  0x75348
publish 0x75374, x20
// android_init_anonymous_namespace
message  0x754f0, x9, x20
prefix40 0x754fc
publish  0x75528, x20
// android_create_namespace
message  0x755f0, x9, x20
prefix32 0x755f8
publish  0x75620, x20
// android_link_namespaces
message 0x756c8, x8, x20
.word   0x756d4
str q0, [x8, #256]
str q0, [x20]
publish 0x75700, x20
// android_link_namespaces_all_libs
message  0x75798, x9, x20
prefix40 0x757a4
publish  0x757d0, x20
