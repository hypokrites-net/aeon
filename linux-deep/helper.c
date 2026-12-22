// SPDX-License-Identifier: BSD-3-Clause
#include <arpa/inet.h>
#include <errno.h>
#include <linux/capability.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <bpf/libbpf.h>
#include "deep.skel.h"
#include "event.h"

static int deliver(void *unused, void *data, size_t size)
{
    (void)unused;
    const struct event *e = data;
    static const char *const kinds[] = {"exec", "exit", "open", "write", "tcp", "udp"};
    if (size != sizeof(*e) || e->kind > UDP)
        return -EINVAL;
    char packet[320];
    int n;
    if (e->kind >= TCP) {
        char addr[INET6_ADDRSTRLEN];
        if (!inet_ntop(e->peer.family, e->peer.addr, addr, sizeof(addr)))
            return -EINVAL;
        n = snprintf(packet, sizeof(packet), "%u\t%s\t%s%s%s:%u", e->pid,
                     kinds[e->kind], e->peer.family == AF_INET6 ? "[" : "",
                     addr, e->peer.family == AF_INET6 ? "]" : "",
                     (unsigned)ntohs(e->peer.port));
    } else {
        n = snprintf(packet, sizeof(packet), "%u\t%s\t%.255s",
                     e->pid, kinds[e->kind], e->name);
    }
    if (n <= 0 || (size_t)n >= sizeof(packet))
        return -EINVAL;
    return send(STDOUT_FILENO, packet, n, MSG_DONTWAIT | MSG_NOSIGNAL) == n ? 0 : -EIO;
}

int main(int argc, char **argv)
{
    if (argc != 2 || getppid() <= 1)
        return 1;
    char *end;
    unsigned long root = strtoul(argv[1], &end, 10);
    if (*end || root <= 1 || root > 4194304)
        return 1;
    struct __user_cap_header_struct hdr = { .version = _LINUX_CAPABILITY_VERSION_3 };
    struct __user_cap_data_struct caps[2] = {0};
    if (syscall(SYS_capget, &hdr, caps) ||
        !(caps[CAP_BPF / 32].effective & (1U << (CAP_BPF % 32)))) {
        static const char denied[] = "no-cap-bpf";
        send(STDOUT_FILENO, denied, sizeof(denied) - 1, MSG_DONTWAIT | MSG_NOSIGNAL);
        return 1;
    }

    struct deep *skel = deep__open();
    if (!skel)
        return 1;
    skel->rodata->owner = getuid();
    skel->rodata->supervisor = getppid();
    skel->rodata->root = root;
    int result = 1;
    struct ring_buffer *ring = NULL;
    if (deep__load(skel))
        goto done;
    ring = ring_buffer__new(bpf_map__fd(skel->maps.events), deliver, NULL, NULL);
    if (!ring || deep__attach(skel))
        goto done;

    // The parent owns the only write end. EOF cancels even on parent death.
    struct pollfd control = { .fd = STDIN_FILENO, .events = POLLIN };
    while (poll(&control, 1, 0) == 0) {
        if (ring_buffer__poll(ring, 100) < 0 || skel->bss->lost) {
            fputs("deep: event loss or disconnect, continuing /proc\n", stderr);
            goto done;
        }
    }
    result = 0;
done:
    ring_buffer__free(ring);
    deep__destroy(skel);
    return result;
}
