//! The channel of one split session, on fds 3/4/5 of each box (`IsolateBox::command_with_channel`). Every
//! daemon copy is dropped once both sides are spawned.

use crate::error::GradeError;
use judge_sandbox::ChannelFds;
use std::os::fd::OwnedFd;

/// Two crossed pipes: each side reads on fd 3 what the other writes on fd 4. Both ends block.
pub struct PipeChannel {
    pub jury: ChannelFds,
    pub contestant: ChannelFds,
}

impl PipeChannel {
    pub fn create() -> Result<PipeChannel, GradeError> {
        let (jury_reads, contestant_writes) = std::io::pipe()?;
        let (contestant_reads, jury_writes) = std::io::pipe()?;
        let null = || -> Result<OwnedFd, GradeError> { Ok(std::fs::File::open("/dev/null")?.into()) };
        Ok(PipeChannel {
            jury: ChannelFds { from_peer: jury_reads.into(), to_peer: jury_writes.into(), spare: null()? },
            contestant: ChannelFds {
                from_peer: contestant_reads.into(),
                to_peer: contestant_writes.into(),
                spare: null()?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn each_side_reads_what_the_other_writes_and_sees_the_end_when_it_exits() {
        let PipeChannel { jury, contestant } = PipeChannel::create().unwrap();
        for (writer, reader) in [(contestant.to_peer, jury.from_peer), (jury.to_peer, contestant.from_peer)] {
            std::fs::File::from(writer).write_all(b"ping").unwrap();
            let mut seen = Vec::new();
            std::fs::File::from(reader).read_to_end(&mut seen).unwrap();
            assert_eq!(seen, b"ping");
        }
    }
}
