/* A stack as Windows grows it: only when the page right below it is touched.
 * Without an argument the deep function runs unprepared. */
#define _GNU_SOURCE
#include <asm/prctl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#define SIZE (1 << 20)
#define PAGE 4096
#define SKIPPED 3

int run_on(char *top, uint64_t is_prepared);
__asm__(
    ".globl run_on\n"
    "run_on:\n"
    "    push %rbp\n"
    "    mov %rsp, %rbp\n"
    "    mov %rdi, %rsp\n"
    "    test %rsi, %rsi\n"
    "    jz 1f\n"
    "    call __fol_win_ready_stack\n"
    "1:  movzbl -40000(%rsp), %eax\n"
    "    mov %rbp, %rsp\n"
    "    pop %rbp\n"
    "    ret\n");

/* What the library needs of Windows, none of which runs here. */
void *__imp_GetStdHandle, *__imp_GetModuleHandleExW, *__fol_win_files[1024];

/* The block that describes a thread, with the fields that matter. */
static struct {
    char *before[2], *limit, *between[3], *self, *rest[648], *start;
} thread;
static int pages;

static void fault(int number, siginfo_t *info, void *context) {
    (void)number, (void)context;
    char *at = info->si_addr;
    if (at < thread.limit - PAGE || at >= thread.limit) {
        _exit(SKIPPED);
    }
    thread.limit -= PAGE;
    mprotect(thread.limit, PAGE, PROT_READ | PROT_WRITE);
    pages++;
}

int main(int count, char **arguments) {
    (void)arguments;
    char *stack = mmap(NULL, SIZE, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    char *top = stack + SIZE;
    thread.limit = top - 2 * PAGE;
    mprotect(thread.limit, 2 * PAGE, PROT_READ | PROT_WRITE);
    thread.self = (char *)&thread;
    thread.start = stack;
    syscall(SYS_arch_prctl, ARCH_SET_GS, &thread);
    stack_t other = { .ss_sp = malloc(65536), .ss_size = 65536 };
    sigaltstack(&other, NULL);
    struct sigaction action = { .sa_sigaction = fault, .sa_flags = SA_SIGINFO | SA_ONSTACK };
    sigaction(SIGSEGV, &action, NULL);
    run_on(top - 64, count > 1);
    int first = pages;
    run_on(top - 64, count > 1);
    return first == 0 || pages != first || thread.limit < stack + 65536;
}
