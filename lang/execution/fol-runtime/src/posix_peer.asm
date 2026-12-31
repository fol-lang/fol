.arch x86_64
.abi sysv64

.section .text, align=16

// Returns the peer address from the last udp_try_recv_from on this thread.
.export fn fol_rt_udp_last_peer(out: ptr) -> void {
    push rbx
    mov rbx, rdi
    call @__fol_rt_udp_peer
    mov rdi, rbx
    mov rsi, rax
    call @__fol_rt_out_text
    pop rbx
    ret
}
