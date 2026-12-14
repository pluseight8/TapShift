#ifndef __aarch64__
#error "This diagnostic must be built for AArch64."
#endif

#ifdef TAPSHIFT_SPLIT_REVISION
__attribute__((visibility("default"))) int
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_splitRevision(void *environment, void *type)
{
    (void)environment;
    (void)type;
    return TAPSHIFT_SPLIT_REVISION;
}
#endif

// JNI has two opaque pointer arguments followed by a Java long and int.
// The library is freestanding, so it needs no NDK runtime or JNI headers.
__attribute__((visibility("default"))) long long
Java_io_github_pluseight8_tapshiftarm64_Arm64Probe_fold(
    void *environment, void *type, long long seed, int rounds)
{
    (void)environment;
    (void)type;
    unsigned long long state = (unsigned long long)seed;
    for (int i = 0; i < rounds; ++i) {
        state += 0x9e3779b97f4a7c15ULL + (unsigned int)i;
        __asm__("ror %0, %0, #17" : "+r"(state));
        state *= 0xd6e8feb86659fd93ULL;
    }
    return (long long)state;
}
