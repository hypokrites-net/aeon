// SPDX-License-Identifier: BSD-3-Clause OR GPL-2.0
#include "vmlinux.h"
#include <bpf/bpf_helpers.h>
#include <bpf/bpf_core_read.h>
#include <bpf/bpf_tracing.h>
#include "event.h"

char LICENSE[] SEC("license") = "Dual BSD/GPL";
const volatile unsigned int owner, supervisor, root;
volatile unsigned int lost;

struct {
    __uint(type, BPF_MAP_TYPE_RINGBUF);
    __uint(max_entries, 1 << 20);
} events SEC(".maps");

// Check ancestry before reading paths or addresses. A caller cannot nominate
// an unrelated PID. Reparented or excessively deep trees fail closed.
static __always_inline unsigned int member(void)
{
    if ((unsigned int)bpf_get_current_uid_gid() != owner)
        return 0;
    unsigned int pid = bpf_get_current_pid_tgid() >> 32;
    struct task_struct *task = (void *)bpf_get_current_task();
    for (int i = 0; i < 32; i++) {
        unsigned int id = BPF_CORE_READ(task, tgid);
        if (id <= 1)
            break;
        task = BPF_CORE_READ(task, real_parent);
        if (id == root)
            return BPF_CORE_READ(task, tgid) == supervisor ? pid : 0;
    }
    return 0;
}

static __always_inline int submit(struct event *e)
{
    if (bpf_ringbuf_output(&events, e, sizeof(*e), 0))
        lost = 1;
    return 0;
}

static __always_inline int process(unsigned int kind)
{
    struct event e = { .pid = member(), .kind = kind };
    if (!e.pid || bpf_get_current_comm(e.name, 16))
        return 0;
    return submit(&e);
}

SEC("tp/sched/sched_process_exec")
int on_exec(void *ctx) { return process(EXEC); }

SEC("tp/sched/sched_process_exit")
int on_exit(void *ctx)
{
    unsigned long long ids = bpf_get_current_pid_tgid();
    return (unsigned int)ids == (ids >> 32) ? process(EXIT) : 0;
}

SEC("tp/syscalls/sys_enter_openat")
int on_open(struct trace_event_raw_sys_enter *ctx)
{
    struct event e = { .pid = member(), .kind = OPEN };
    if (!e.pid)
        return 0;
    long n = bpf_probe_read_user_str(e.name, sizeof(e.name), (void *)ctx->args[1]);
    return n > 1 && n < sizeof(e.name) ? submit(&e) : 0;
}

SEC("fentry/vfs_write")
int BPF_PROG(on_write, struct file *file)
{
    struct event e = { .pid = member(), .kind = WRITE };
    if (!e.pid)
        return 0;
    const unsigned char *name = BPF_CORE_READ(file, f_path.dentry, d_name.name);
    if (bpf_probe_read_kernel_str(e.name, sizeof(e.name), name) <= 1)
        return 0;
    return submit(&e);
}

SEC("fentry/security_socket_connect")
int BPF_PROG(on_connect, struct socket *sock, struct sockaddr *address, int len)
{
    struct event e = { .pid = member() };
    if (!e.pid || len < 2)
        return 0;
    unsigned short proto = BPF_CORE_READ(sock, sk, sk_protocol);
    if (proto != 6 && proto != 17)
        return 0;
    e.kind = proto == 6 ? TCP : UDP;
    e.peer.family = BPF_CORE_READ(address, sa_family);
    if (e.peer.family == 2 && len >= 16) {
        struct sockaddr_in *v4 = (void *)address;
        e.peer.port = BPF_CORE_READ(v4, sin_port);
        if (bpf_core_read(e.peer.addr, 4, &v4->sin_addr))
            return 0;
    } else if (e.peer.family == 10 && len >= 28) {
        struct sockaddr_in6 *v6 = (void *)address;
        e.peer.port = BPF_CORE_READ(v6, sin6_port);
        if (bpf_core_read(e.peer.addr, 16, &v6->sin6_addr))
            return 0;
    } else {
        return 0;
    }
    return submit(&e);
}
