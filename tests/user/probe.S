/* SPDX-License-Identifier: MPL-2.0 */
.option norelax
.global _start
.text
_start:
    andi t0, sp, 15
    bnez t0, fail
    ld t0, 0(sp)
    li t1, 2
    bne t0, t1, fail
    ld t0, 16(sp)
    lbu s1, 0(t0)
    li t1, '0'
    sub s1, s1, t1
    li t1, 1
    bgtu s1, t1, fail
    ld t0, 24(sp)
    bnez t0, fail
    ld t0, 32(sp)
    la t1, env_expected
1:  lbu t2, 0(t0)
    lbu t3, 0(t1)
    bne t2, t3, fail
    addi t0, t0, 1
    addi t1, t1, 1
    bnez t2, 1b
    addi t0, sp, 32
2:  ld t1, 0(t0)
    addi t0, t0, 8
    bnez t1, 2b
    li t4, 0
3:  ld t1, 0(t0)
    ld t2, 8(t0)
    addi t0, t0, 16
    beqz t1, 5f
    li t3, 6                   # AT_PAGESZ
    bne t1, t3, 4f
    li t3, 4096
    bne t2, t3, fail
    ori t4, t4, 1
4:  li t3, 9                   # AT_ENTRY
    bne t1, t3, 3b
    la t3, _start
    bne t2, t3, fail
    ori t4, t4, 2
    j 3b
5:  li t3, 3
    bne t4, t3, fail

    # Two address spaces write different values to the same virtual address.
    la tp, private_slot
    ld t0, 0(tp)
    bnez t0, fail
    addi s2, s1, 41
    amoswap.d.aqrl t0, s2, (tp)
    bnez t0, fail
    fcvt.d.l fs0, s2

    # A trap with an invalid pointer must return -EFAULT, preserving TLS/FPU.
    li a0, 1
    li a1, -4096
    li a2, 1
    li a7, 64
    ecall
    li t0, -14
    bne a0, t0, fail
    fcvt.l.d t0, fs0
    bne t0, s2, fail
    ld t0, 0(tp)
    bne t0, s2, fail

    li a0, 1
    la a1, payload0
    slli t0, s1, 1
    add a1, a1, t0
    li a2, 2
    li a7, 64
    ecall
    li t0, 2
    bne a0, t0, fail
    addi a0, s1, 40
    j end
fail:
    li a0, 99
end:
    li a7, 93
    ecall
    unimp
.section .rodata
env_expected: .asciz "OSTD_PROBE=1"
payload0: .ascii "0\n1\n"
.section .data
.balign 8
private_slot: .dword 0

/* Separate image entry for the controlled user-mode fault probe. */
.global fault_load
.text
fault_load:
    li t0, -0x7fe00000         # Kernel virtual address on QEMU virt.
    ld t0, 0(t0)
    li a0, 98
    j end

/* Each address space runs the same instructions at the same virtual addresses. */
.global isolation_start
.text
isolation_start:
    ld t0, 16(sp)
    lbu s0, 0(t0)
    addi s0, s0, -48
    addi s1, s0, 1
    slli s1, s1, 8
    li s2, 0
    li s3, 0
    li s4, 0x80000
    li s5, 0x90000
iso_round:
    ld t0, 0(s4)
    bne t0, s3, fail
    addi s2, s2, 1
    add s3, s1, s2
    sd s3, 0(s4)
    mv a0, s3
    li a7, 0x7f00
    ecall
    li t0, 3
    bne s2, t0, iso_done_check
    ld t1, 0(s5)              # Only space A owns this mapping.
    bnez s0, fail             # Space B must fault before reaching here.
    li t0, 0x41
    bne t1, t0, fail
iso_done_check:
    li t0, 6
    bne s2, t0, iso_round
    li a0, 42
    j end
