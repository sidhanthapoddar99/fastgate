/* A libc-free x86-64 command with exactly one runtime file input supplied as argv[1]. */
        .text
        .globl _start
_start:
        cmpq $2, (%rsp)
        je open
        cmpq $3, (%rsp)
        jne error
        movq 40(%rsp), %rsi             /* first environment entry */
        testq %rsi, %rsi
        jz error
        cmpq $0, 48(%rsp)               /* exact scrubbed environment */
        jne error
        leaq test_env(%rip), %rdi
        movl $test_env_end-test_env, %ecx
        repe cmpsb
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
        .section .rodata
test_env:
        .asciz "FAST_GATE_TEST_VALUE=bound"
test_env_end:
