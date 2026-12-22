// SPDX-License-Identifier: BSD-3-Clause
enum kind { EXEC, EXIT, OPEN, WRITE, TCP, UDP };
struct event {
    unsigned int pid, kind;
    union {
        char name[256];
        struct {
            unsigned short family, port;
            unsigned char addr[16];
        } peer;
    };
};
