pub mod ticks;
pub mod time;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickCount(pub u16);

impl TickCount {
    pub const ALL: [TickCount; 10] = [
        TickCount(10),
        TickCount(20),
        TickCount(50),
        TickCount(100),
        TickCount(200),
        TickCount(500),
        TickCount(1000),
        TickCount(2000),
        TickCount(5000),
        TickCount(10000),
    ];

    pub fn is_custom(&self) -> bool {
        !Self::ALL.contains(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventBars {
    Volume { amount: u64 },
    Range { ticks: u32 },
    Renko { ticks: u32 },
    PointAndFigure { ticks: u32, reversal: u8 },
}

impl std::fmt::Display for EventBars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Volume { amount } => write!(f, "Vol {amount}"),
            Self::Range { ticks } => write!(f, "Range {ticks}t"),
            Self::Renko { ticks } => write!(f, "Renko {ticks}t"),
            Self::PointAndFigure { ticks, reversal } => write!(f, "P&F {ticks}t × {reversal}"),
        }
    }
}

impl std::fmt::Display for TickCount {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}T", self.0)
    }
}
