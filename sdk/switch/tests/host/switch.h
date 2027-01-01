// The few functions of libnx that sdk/switch calls, for its tests on a PC. test_nx.cpp plays the console.
#pragma once

#include <cstddef>
#include <cstdint>
#include <sys/random.h>

using u32 = std::uint32_t;
using Result = u32;
#define R_SUCCEEDED(result) ((result) == 0)

enum NifmServiceType { NifmServiceType_User = 0 };
enum NifmInternetConnectionType { NifmInternetConnectionType_WiFi = 1 };
enum NifmInternetConnectionStatus {
    NifmInternetConnectionStatus_ConnectingUnknown1 = 0,
    NifmInternetConnectionStatus_Connected = 4,
};

namespace host {
inline int sockets = 0;
inline int network = 0;
inline bool airplane = false;
} // namespace host

inline Result socketInitializeDefault() {
    if (host::sockets != 0) {
        return 1; // as libnx does
    }
    host::sockets++;
    return 0;
}
inline void socketExit() {
    host::sockets--;
}
inline Result nifmInitialize(NifmServiceType) {
    host::network++;
    return 0;
}
inline void nifmExit() {
    host::network--;
}
inline Result nifmGetInternetConnectionStatus(NifmInternetConnectionType* type, u32* strength,
                                              NifmInternetConnectionStatus* status) {
    if (host::airplane) {
        return 1;
    }
    *type = NifmInternetConnectionType_WiFi;
    *strength = 3;
    *status = NifmInternetConnectionStatus_Connected;
    return 0;
}
inline void randomGet(void* out, std::size_t size) {
    if (getrandom(out, size, 0) != static_cast<ssize_t>(size)) {
        __builtin_trap();
    }
}
