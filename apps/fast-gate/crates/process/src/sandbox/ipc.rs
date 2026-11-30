use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule,
};
use std::{collections::BTreeMap, io};

#[derive(Clone, Copy)]
pub(super) enum Sockets {
    Unix,
    Paired,
}

pub(super) fn filter(sockets: Sockets) -> io::Result<BpfProgram> {
    let mut deny: BTreeMap<_, Vec<_>> = BLOCKED.iter().map(|&call| (call, Vec::new())).collect();
    for socket in [libc::SYS_socket, libc::SYS_socketpair] {
        let other_domain = SeccompCondition::new(
            0,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Ne,
            libc::AF_UNIX as u64,
        )
        .map_err(io::Error::other)?;
        deny.insert(
            socket,
            vec![SeccompRule::new(vec![other_domain]).map_err(io::Error::other)?],
        );
    }
    if matches!(sockets, Sockets::Paired) {
        // Anonymous socketpair stays available. There is no descriptor path
        // to a pathname socket, including datagram sends without connect().
        deny.insert(libc::SYS_socket, Vec::new());
    }
    let arch = std::env::consts::ARCH
        .try_into()
        .map_err(io::Error::other)?;
    let errno = SeccompAction::Errno(libc::EPERM as u32);
    let rejection = errno.clone().into();
    let compiled = SeccompFilter::new(deny, SeccompAction::Allow, errno, arch)
        .and_then(BpfProgram::try_from)
        .map_err(io::Error::other)?;
    Ok(require_native_calls(compiled, rejection))
}

// x32 shares x86_64's audit architecture but numbers its calls separately. Reject it before
// applying the native syscall table, including on kernels whose x32 support is enabled.
#[cfg(target_arch = "x86_64")]
fn require_native_calls(mut program: BpfProgram, rejection: u32) -> BpfProgram {
    use seccompiler::sock_filter;
    program.splice(
        ..0,
        [
            sock_filter {
                code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
                jt: 0,
                jf: 0,
                k: 0,
            },
            sock_filter {
                code: (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16,
                jt: 0,
                jf: 1,
                k: 0x4000_0000,
            },
            sock_filter {
                code: (libc::BPF_RET | libc::BPF_K) as u16,
                jt: 0,
                jf: 0,
                k: rejection,
            },
        ],
    );
    program
}

#[cfg(not(target_arch = "x86_64"))]
fn require_native_calls(program: BpfProgram, _: u32) -> BpfProgram {
    program
}

const BLOCKED: &[i64] = &[
    // System V IPC and POSIX message queues.
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmdt,
    libc::SYS_shmctl,
    libc::SYS_semget,
    libc::SYS_semop,
    libc::SYS_semtimedop,
    libc::SYS_semctl,
    libc::SYS_msgget,
    libc::SYS_msgsnd,
    libc::SYS_msgrcv,
    libc::SYS_msgctl,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    libc::SYS_mq_timedsend,
    libc::SYS_mq_timedreceive,
    libc::SYS_mq_notify,
    libc::SYS_mq_getsetattr,
    // Descriptor imports and other access to another process or kernel-held state.
    libc::SYS_recvmsg,
    libc::SYS_recvmmsg,
    libc::SYS_pidfd_getfd,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_perf_event_open,
    libc::SYS_bpf,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    // Alternate I/O and namespace operations that would change the verified view.
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_register,
    libc::SYS_io_uring_enter,
    libc::SYS_open_by_handle_at,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_mount_setattr,
    libc::SYS_unshare,
    libc::SYS_setns,
];
