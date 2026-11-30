/* A libc-free x86-64 fixture for one file read, a scrubbed environment and a mount probe. */
        .text
        .globl _start
_start:
        movq %rsp, %r15               /* initial stack, before any calls */
        cmpq $5, (%rsp)
        je directory_probe
        cmpq $4, (%rsp)
        je statx_probe
        cmpq $2, (%rsp)
        je open
        cmpq $3, (%rsp)
        jne error
        movq 24(%rsp), %rsi             /* second argument */
        cmpb $47, (%rsi)               /* absolute literal probe */
        je literal_probe
        cmpb $97, (%rsi)               /* affinity probe */
        je affinity_probe
        cmpb $104, (%rsi)              /* protected runtime cap probe */
        je wait_for_retirement
        cmpb $118, (%rsi)              /* check a working-tree name */
        je visible_probe
        cmpb $101, (%rsi)              /* normal command failure with exit 2 */
        je error
        cmpb $111, (%rsi)              /* write one line on each output stream */
        je output_failure
        cmpb $110, (%rsi)              /* check the exact ordinary argv[0] */
        je name_probe
        cmpb $112, (%rsi)              /* stdout and stderr must not alias */
        je pipes_probe
        cmpb $103, (%rsi)              /* observe the namespace's groups */
        je groups_probe
        cmpl $0x3d647763, (%rsi)        /* "cwd=" */
        je cwd_probe
        cmpb $114, (%rsi)              /* explicitly listed per-run variable */
        je run_environment
        cmpb $115, (%rsi)
        je stdin_probe
        cmpb $107, (%rsi)
        je kernel_stack_probe
        cmpb $119, (%rsi)
        je carrier_probe
        cmpq $0, 64(%rsp)
        jne error
        movq 40(%rsp), %rsi             /* first environment entry */
        testq %rsi, %rsi
        jz error
        leaq test_env(%rip), %rdi
        movl $test_env_end-test_env, %ecx
        repe cmpsb
        jne error
        movq 48(%rsp), %rsi
        leaq test_locale(%rip), %rdi
        movl $test_locale_end-test_locale, %ecx
        repe cmpsb
        jne error
        movq 56(%rsp), %rsi
        leaq test_zone(%rip), %rdi
        movl $test_zone_end-test_zone, %ecx
        repe cmpsb
        jne error
        subq $16, %rsp
        movl $228, %eax                 /* clock_gettime */
        xorl %edi, %edi                 /* CLOCK_REALTIME */
        movq %rsp, %rsi
        syscall
        addq $16, %rsp
        testq %rax, %rax
        jne error
open:
        movq 16(%rsp), %rsi
        movl $257, %eax                 /* openat */
        movl $-100, %edi                /* AT_FDCWD */
        xorl %edx, %edx                 /* O_RDONLY */
        syscall
        testq %rax, %rax
        js error
        movl %eax, %edi
        leaq -8(%rsp), %rsi
        movl $1, %edx
        xorl %eax, %eax                 /* read */
        syscall
        cmpq $1, %rax
        jne error
        xorl %edi, %edi
        cmpb $33, -8(%rsp)
        sete %dil
        jmp done
error:
        movl $2, %edi
done:
        movl $60, %eax                  /* exit */
        syscall
output_failure:
        movl $1, %eax                   /* write */
        movl $1, %edi
        leaq stdout_msg(%rip), %rsi
        movl $stdout_end-stdout_msg, %edx
        syscall
        movl $1, %eax
        movl $2, %edi
        leaq stderr_msg(%rip), %rsi
        movl $stderr_end-stderr_msg, %edx
        syscall
        movl $1, %edi
        jmp done
wait_for_retirement:
        jmp wait_for_retirement
visible_probe:
        movl $257, %eax                 /* openat */
        movl $-100, %edi                /* AT_FDCWD */
        xorl %edx, %edx
        syscall
        xorl %edi, %edi
        testq %rax, %rax
        setns %dil
        jmp done
name_probe:
        movq 8(%rsp), %rsi
        leaq expected_name(%rip), %rdi
        movl $expected_name_end-expected_name, %ecx
        repe cmpsb
        jne error
        movl $31, %r8d                /* AT_EXECFN */
        call auxv_value
        movq %rax, %rsi
        leaq expected_name(%rip), %rdi
        movl $expected_name_end-expected_name, %ecx
        repe cmpsb
        jne error
        jmp open
auxv_value:
        movq (%r15), %rcx
        leaq 16(%r15,%rcx,8), %rcx    /* first environment entry */
auxv_environment:
        cmpq $0, (%rcx)
        leaq 8(%rcx), %rcx
        jne auxv_environment
auxv_next:
        movq (%rcx), %rdx
        testq %rdx, %rdx
        jz error
        cmpq %r8, %rdx
        je auxv_found
        addq $16, %rcx
        jmp auxv_next
auxv_found:
        movq 8(%rcx), %rax
        ret
kernel_stack_probe:
        testq $15, %r15               /* x86-64 ABI initial alignment */
        jnz error
        movl $23, %r8d                /* AT_SECURE */
        call auxv_value
        testq %rax, %rax
        jnz error
        movl $15, %r8d                /* AT_PLATFORM */
        call auxv_value
        movq %rax, %rsi
        leaq expected_platform(%rip), %rdi
        movl $expected_platform_end-expected_platform, %ecx
        repe cmpsb
        jne error
        movl $33, %r8d                /* AT_SYSINFO_EHDR */
        call auxv_value
        cmpl $0x464c457f, (%rax)
        jne error
        movl $3, %r8d                 /* AT_PHDR */
        call auxv_value
        testq %rax, %rax
        jz error
        movl $4, %r8d                 /* AT_PHENT */
        call auxv_value
        cmpq $56, %rax
        jne error
        movl $5, %r8d                 /* AT_PHNUM */
        call auxv_value
        testq %rax, %rax
        jz error
        movl $7, %r8d                 /* AT_BASE, no ELF interpreter */
        call auxv_value
        testq %rax, %rax
        jnz error
        movl $9, %r8d                 /* AT_ENTRY */
        call auxv_value
        leaq _start(%rip), %rdx
        cmpq %rdx, %rax
        jne error
        movl $25, %r8d                /* AT_RANDOM */
        call auxv_value
        testq %rax, %rax
        jz error
        movl $51, %r8d                /* AT_MINSIGSTKSZ */
        call auxv_value
        testq %rax, %rax
        jz error
        jmp open
stdin_probe:
        movl $0, -8(%rsp)
        movl $1, -4(%rsp)             /* pollfd for fd 0, POLLIN */
        leaq -8(%rsp), %rdi
        movl $1, %esi
        xorl %edx, %edx
        movl $7, %eax
        syscall
        cmpq $1, %rax
        jne error
        cmpw $16, -2(%rsp)           /* POLLHUP only */
        jne error
        jmp open
carrier_probe:
        movq 40(%rsp), %rsi
        testq %rsi, %rsi
        jz error
        leaq expected_carrier(%rip), %rdi
        movl $expected_carrier_end-expected_carrier, %ecx
        repe cmpsb
        jne error
        jmp open
run_environment:
        movq 40(%rsp), %rsi
        testq %rsi, %rsi
        jz error
        leaq run_dir_var(%rip), %rdi
        movl $run_dir_var_end-run_dir_var, %ecx
        repe cmpsb
        jne error
        jmp open
cwd_probe:
        leaq 4(%rsi), %r9              /* strip "cwd=" */
        subq $4096, %rsp
        movq %rsp, %rdi
        movl $4096, %esi
        movl $79, %eax                 /* getcwd */
        syscall
        testq %rax, %rax
        js error
        movq %rax, %rcx
        movq %r9, %rsi
        repe cmpsb
        jne error
        addq $4096, %rsp
        jmp open
pipes_probe:
        movl $72, %eax                  /* fcntl */
        movl $1, %edi
        movl $3, %esi                   /* F_GETFL */
        syscall
        testq %rax, %rax
        js error
        movl %eax, %r12d
        movl %eax, %edx
        orl $2048, %edx                 /* O_NONBLOCK */
        movl $4, %esi                   /* F_SETFL */
        movl $72, %eax
        syscall
        testq %rax, %rax
        js error
        movl $72, %eax
        movl $2, %edi
        movl $3, %esi
        syscall
        testq %rax, %rax
        js error
        testl $2048, %eax
        jnz error
        movl $72, %eax
        movl $1, %edi
        movl $4, %esi
        movl %r12d, %edx
        syscall
        testq %rax, %rax
        js error
        jmp open
groups_probe:
        movl $115, %eax                /* getgroups */
        xorl %edi, %edi
        xorl %esi, %esi
        syscall
        testq %rax, %rax
        js error
        jmp open
affinity_probe:
        subq $128, %rsp
        movl $204, %eax                 /* sched_getaffinity */
        xorl %edi, %edi
        movl $128, %esi
        movq %rsp, %rdx
        syscall
        addq $128, %rsp
        testq %rax, %rax
        js error
        jmp open
literal_probe:
        leaq expected_literal(%rip), %rdi
        movl $expected_literal_end-expected_literal, %ecx
        repe cmpsb
        jne error
        jmp open
directory_probe:
        movq 16(%rsp), %rsi
        movl $257, %eax                 /* openat */
        movl $-100, %edi                /* AT_FDCWD */
        movl $0x10000, %edx             /* O_DIRECTORY */
        syscall
        testq %rax, %rax
        js error
        movl %eax, %edi
        subq $256, %rsp
        movq %rsp, %rsi
        movl $256, %edx
        movl $217, %eax                 /* getdents64 */
        syscall
        testq %rax, %rax
        jle error
        xorl %edi, %edi
        jmp done
statx_probe:
        movq 32(%rsp), %r12            /* mode for the mount-ID probe */
        subq $256, %rsp
        movl $332, %eax                 /* statx */
        movl $-100, %edi                /* AT_FDCWD */
        leaq cwd(%rip), %rsi
        xorl %edx, %edx
        movl $0x4000, %r10d             /* STATX_MNT_ID_UNIQUE */
        movq %rsp, %r8
        syscall
        testq %rax, %rax
        jnz error
        testl $0x4000, (%rsp)
        jz error
        cmpb $99, (%r12)               /* check-only leaves the trace to show statx */
        je statx_done
        movl $1, %eax                   /* write mount ID to stdout */
        movl $1, %edi
        leaq 144(%rsp), %rsi
        movl $8, %edx
        syscall
        cmpq $8, %rax
        jne error
statx_done:
        xorl %edi, %edi
        jmp done
        .section .rodata
cwd:
        .asciz "."
expected_literal:
        .asciz "/physical-cache-fixture/input"
expected_literal_end:
test_env:
        .asciz "FAST_GATE_TEST_VALUE=bound"
test_env_end:
test_locale:
        .asciz "LC_ALL=C"
test_locale_end:
test_zone:
        .asciz "TZ=UTC0"
test_zone_end:
stdout_msg:
        .ascii "protected stdout sample: synthetic-output-credential\n"
stdout_end:
stderr_msg:
        .ascii "protected stderr sample: synthetic-output-credential\n"
stderr_end:
expected_name:
        .asciz "./command"
expected_name_end:
run_dir_var:
        .ascii "FASTGATE_RUN_DIR=/"
run_dir_var_end:
expected_platform:
        .asciz "x86_64"
expected_platform_end:
expected_carrier:
        .asciz "FASTGATE_PAYLOAD_VALUE_1=preserved"
expected_carrier_end:
