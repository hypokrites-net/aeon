# SPDX-License-Identifier: BSD-3-Clause
OUT := ../target/linux-deep
all: $(OUT)/aeon-deep

$(OUT)/vmlinux.h:
	mkdir -p $(OUT)
	bpftool btf dump file /sys/kernel/btf/vmlinux format c > $@.tmp
	mv $@.tmp $@

$(OUT)/deep.bpf.o: deep.bpf.c event.h $(OUT)/vmlinux.h
	clang -O2 -g -target bpf -I$(OUT) -c $< -o $@

$(OUT)/deep.skel.h: $(OUT)/deep.bpf.o
	bpftool gen skeleton $< name deep > $@.tmp
	mv $@.tmp $@

$(OUT)/aeon-deep: helper.c event.h $(OUT)/deep.skel.h
	$(CC) -O2 -Wall -Wextra -Werror -I$(OUT) $< -lbpf -o $@
