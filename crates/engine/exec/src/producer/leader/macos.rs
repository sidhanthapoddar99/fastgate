//! A producer's group leader in the run's session: its exit is awaited through a kqueue exit
//! waiter while its group is followed, and it stays unreaped until its group is shown empty.

use super::{Ending, Leader, LeaderOs};
use crate::isolation::darwin::producer::GroupLeader;

pub(crate) struct DarwinLeader(GroupLeader);

impl From<DarwinLeader> for Leader {
    fn from(leader: DarwinLeader) -> Self {
        Leader {
            os: LeaderOs::Darwin(leader),
        }
    }
}

impl From<GroupLeader> for Leader {
    fn from(leader: GroupLeader) -> Self {
        DarwinLeader(leader).into()
    }
}

impl DarwinLeader {
    pub(super) fn id(&self) -> u32 {
        self.0.id()
    }

    /// Blocks until the leader exited, leaving it unreaped.
    pub(super) fn wait_ended(&self) -> Result<Ending, String> {
        self.0.wait_ended()
    }

    /// Releases the leader once its group was shown empty.
    pub(super) fn reap(self) -> Result<(), String> {
        self.0.reap()
    }
}
