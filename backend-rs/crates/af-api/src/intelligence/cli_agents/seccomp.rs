//! The seccomp-BPF layer of the CLI sandbox: no new unix sockets, no changes to
//! other processes' limits or scheduling, and no leaving the process group.
//!
//! Landlock cannot restrict `connect()` to a unix socket that has a path, and
//! the privileged runner socket accepts the API's own user. A process that
//! cannot create a unix socket cannot connect to one.
//!
//! | System call | Result |
//! | :--- | :--- |
//! | `socket(AF_UNIX, ..)` | `EACCES` |
//! | `socketpair(AF_UNIX, SOCK_DGRAM or SOCK_RAW, ..)` | `EACCES` |
//! | `socket(AF_INET or AF_INET6, .., IPPROTO_MPTCP or IPPROTO_SCTP)` | `EACCES` |
//! | `io_uring_setup`, `io_uring_enter`, `io_uring_register` | `ENOSYS` |
//! | `setsid`, `setpgid` | `EPERM` |
//! | `prlimit64(pid != 0, .., new_limit != NULL, ..)` | `EPERM` |
//! | `setpriority`, `ioprio_set` for an id other than 0, or in the user form | `EPERM` |
//! | `sched_setaffinity`, `sched_setscheduler`, `sched_setparam`, `sched_setattr` with `pid != 0` | `EPERM` |
//! | any x32 call (x86_64) | `EPERM` |
//! | any call of another architecture, such as `int 0x80` | process killed |
//!
//! Stream and sequenced-packet socket pairs stay available: runtimes use them
//! for child stdio and signal handling, and a connected one cannot be pointed
//! at another address. A datagram pair could: it accepts `connect()` and
//! `sendto()` with the path of any datagram socket, and the kernel turns a raw
//! unix socket into a datagram one.
//!
//! Landlock's TCP port rules cover only `IPPROTO_TCP`. An MPTCP socket falls
//! back to plain TCP and an SCTP socket is its own stream transport, so either
//! would reach any port.
//!
//! A CLI runs as the API's user, and Landlock does not mediate resource limits
//! or scheduling, so without these rules it could starve the API, for example
//! by lowering the API's open file limit. Only the calling process (id 0) may be
//! changed. A process that names itself or one of its threads by number is
//! refused too, because the filter cannot tell whose number it is. The user
//! forms of `setpriority` and `ioprio_set` reach every process of the user even
//! with id 0.
//!
//! A CLI is stopped by killing its process group. `setsid` and `setpgid` are the
//! calls that leave a group, so every descendant stays in it.

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod filter {
    use seccompiler::{
        apply_filter, BackendError, BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp,
        SeccompCondition, SeccompFilter, SeccompRule,
    };
    use std::collections::BTreeMap;

    /// The socket type without `SOCK_NONBLOCK` and `SOCK_CLOEXEC`.
    const SOCK_TYPE_MASK: u64 = 0xf;
    /// `IPPROTO_MPTCP` from `<linux/in.h>`; not every libc release defines it.
    const IPPROTO_MPTCP: i32 = 262;
    /// `IOPRIO_WHO_USER` from `<linux/ioprio.h>`.
    const IOPRIO_WHO_USER: i32 = 3;
    /// Set in the number of every x32 system call.
    #[cfg(target_arch = "x86_64")]
    const X32_SYSCALL_BIT: u32 = 0x4000_0000;

    /// The compiled programs. They are built before `fork`, so installing them
    /// in the child allocates nothing.
    pub(crate) struct CliFilter {
        /// A seccomp filter has one action for all its rules, so each error
        /// code needs its own program.
        programs: [BpfProgram; 3],
    }

    /// Whether this kernel can run the filter.
    pub(crate) fn kernel_supports_filter() -> bool {
        [libc::SECCOMP_RET_ERRNO, libc::SECCOMP_RET_KILL_PROCESS]
            .iter()
            .all(|action: &u32| {
                // SAFETY: the query reads one `u32` through a valid pointer and
                // writes no memory.
                let result = unsafe {
                    libc::syscall(
                        libc::SYS_seccomp,
                        libc::SECCOMP_GET_ACTION_AVAIL,
                        0 as libc::c_uint,
                        std::ptr::from_ref(action),
                    )
                };
                result == 0
            })
    }

    /// Match when the low 32 bits of argument `index` (all the kernel reads of
    /// an `int`) equal `value` under `mask`.
    fn argument(index: u8, mask: u64, value: i32) -> Result<SeccompCondition, BackendError> {
        SeccompCondition::new(
            index,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::MaskedEq(mask),
            value as u64,
        )
    }

    /// Match when argument `index` is not zero. `width` is how much of it the
    /// kernel reads: 32 bits of an id, all 64 of a pointer.
    fn non_zero(index: u8, width: SeccompCmpArgLen) -> Result<SeccompCondition, BackendError> {
        SeccompCondition::new(index, width, SeccompCmpOp::Ne, 0)
    }

    /// Calls that would change another process, such as the API, or take a
    /// descendant out of the process group that is killed to stop the CLI.
    fn process_rules() -> Result<BTreeMap<i64, Vec<SeccompRule>>, BackendError> {
        let id = |index| non_zero(index, SeccompCmpArgLen::Dword);
        // `prlimit64(pid, resource, new, old)`: reading stays possible.
        let set_limit = SeccompRule::new(vec![id(0)?, non_zero(2, SeccompCmpArgLen::Qword)?])?;
        // `(which, who, value)`: another id, or every process of a user.
        let priority = |user_form: i32| -> Result<Vec<SeccompRule>, BackendError> {
            Ok(vec![
                SeccompRule::new(vec![id(1)?])?,
                SeccompRule::new(vec![argument(0, u64::from(u32::MAX), user_form)?])?,
            ])
        };
        let mut rules = BTreeMap::from([
            // An empty rule list matches every call.
            (libc::SYS_setsid, Vec::new()),
            (libc::SYS_setpgid, Vec::new()),
            (libc::SYS_prlimit64, vec![set_limit]),
            (libc::SYS_setpriority, priority(libc::PRIO_USER as i32)?),
            (libc::SYS_ioprio_set, priority(IOPRIO_WHO_USER)?),
        ]);
        // `(pid, ..)`.
        for call in [
            libc::SYS_sched_setaffinity,
            libc::SYS_sched_setscheduler,
            libc::SYS_sched_setparam,
            libc::SYS_sched_setattr,
        ] {
            rules.insert(call, vec![SeccompRule::new(vec![id(0)?])?]);
        }
        Ok(rules)
    }

    /// Return `errno` for the listed calls and allow every other one. The
    /// program first kills a process calling through another architecture.
    fn deny(
        rules: BTreeMap<i64, Vec<SeccompRule>>,
        errno: i32,
    ) -> Result<BpfProgram, BackendError> {
        SeccompFilter::new(
            rules,
            SeccompAction::Allow,
            SeccompAction::Errno(errno as u32),
            std::env::consts::ARCH.try_into()?,
        )?
        .try_into()
    }

    /// x32 calls report the x86_64 architecture under other numbers, which
    /// would slip past rules that name the x86_64 numbers.
    #[cfg(target_arch = "x86_64")]
    fn reject_x32(program: BpfProgram) -> BpfProgram {
        use seccompiler::sock_filter;
        let instruction = |code: u32, jt: u8, jf: u8, k: u32| sock_filter {
            code: code as u16,
            jt,
            jf,
            k,
        };
        let mut guarded = vec![
            // A = seccomp_data.nr, at offset 0.
            instruction(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
            // If the x32 bit is set run the next instruction, else skip it.
            instruction(
                libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K,
                0,
                1,
                X32_SYSCALL_BIT,
            ),
            // Fail the call with EPERM.
            instruction(
                libc::BPF_RET | libc::BPF_K,
                0,
                0,
                libc::SECCOMP_RET_ERRNO | libc::EPERM as u32,
            ),
        ];
        // Jumps are relative, so the compiled program runs unchanged after.
        guarded.extend(program);
        guarded
    }

    #[cfg(not(target_arch = "x86_64"))]
    fn reject_x32(program: BpfProgram) -> BpfProgram {
        program
    }

    impl CliFilter {
        pub(crate) fn build() -> Result<Self, BackendError> {
            let unix = || argument(0, u64::from(u32::MAX), libc::AF_UNIX);
            let datagram_pair =
                |kind: i32| SeccompRule::new(vec![unix()?, argument(1, SOCK_TYPE_MASK, kind)?]);
            // Protocols that Landlock's TCP port rules do not see.
            let unscoped_stream = |family: i32, protocol: i32| {
                SeccompRule::new(vec![
                    argument(0, u64::from(u32::MAX), family)?,
                    argument(2, u64::from(u32::MAX), protocol)?,
                ])
            };
            let mut socket_rules = vec![SeccompRule::new(vec![unix()?])?];
            for family in [libc::AF_INET, libc::AF_INET6] {
                for protocol in [IPPROTO_MPTCP, libc::IPPROTO_SCTP] {
                    socket_rules.push(unscoped_stream(family, protocol)?);
                }
            }
            let sockets = BTreeMap::from([
                (libc::SYS_socket, socket_rules),
                (
                    libc::SYS_socketpair,
                    vec![
                        datagram_pair(libc::SOCK_DGRAM)?,
                        datagram_pair(libc::SOCK_RAW)?,
                    ],
                ),
            ]);
            // io_uring creates and connects sockets without those system calls.
            // An empty rule list matches every call. Runtimes treat `ENOSYS` as
            // "not available" and fall back.
            let io_uring = BTreeMap::from([
                (libc::SYS_io_uring_setup, Vec::new()),
                (libc::SYS_io_uring_enter, Vec::new()),
                (libc::SYS_io_uring_register, Vec::new()),
            ]);
            Ok(Self {
                programs: [
                    reject_x32(deny(sockets, libc::EACCES)?),
                    deny(io_uring, libc::ENOSYS)?,
                    deny(process_rules()?, libc::EPERM)?,
                ],
            })
        }

        /// Restrict the calling thread and everything it execs or forks. Safe
        /// between `fork` and `exec`: it only makes the `prctl` and `seccomp`
        /// system calls and builds its error from a raw OS code.
        pub(crate) fn install(&self) -> std::io::Result<()> {
            for program in &self.programs {
                apply_filter(program)
                    .map_err(|_| std::io::Error::from_raw_os_error(libc::EPERM))?;
            }
            Ok(())
        }
    }
}

/// No filter is defined for this architecture.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod filter {
    pub(crate) struct CliFilter;

    pub(crate) fn kernel_supports_filter() -> bool {
        false
    }

    impl CliFilter {
        pub(crate) fn build() -> Result<Self, std::convert::Infallible> {
            Ok(Self)
        }

        pub(crate) fn install(&self) -> std::io::Result<()> {
            Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
        }
    }
}

pub(super) use filter::{kernel_supports_filter, CliFilter};
