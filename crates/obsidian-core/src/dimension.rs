//! Bedrock dimensions and their vertical extents.

/// A Bedrock dimension. The discriminants are the ids Bedrock uses in
/// LevelDB chunk keys and in network packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum Dimension {
    Overworld = 0,
    Nether = 1,
    End = 2,
}

impl Dimension {
    pub fn from_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::Overworld),
            1 => Some(Self::Nether),
            2 => Some(Self::End),
            _ => None,
        }
    }

    pub fn id(self) -> i32 {
        self as i32
    }

    /// Lowest block Y (inclusive) for worlds created on current versions.
    pub fn min_y(self) -> i32 {
        match self {
            Self::Overworld => -64,
            Self::Nether | Self::End => 0,
        }
    }

    /// Height in blocks.
    pub fn height(self) -> i32 {
        match self {
            Self::Overworld => 384,
            Self::Nether => 128,
            Self::End => 256,
        }
    }

    /// Highest block Y (exclusive).
    pub fn max_y(self) -> i32 {
        self.min_y() + self.height()
    }

    /// Lowest sub-chunk index (sub-chunk Y = block Y >> 4).
    pub fn min_subchunk(self) -> i8 {
        (self.min_y() >> 4) as i8
    }

    /// Number of 16-block sub-chunks in a column.
    pub fn subchunk_count(self) -> usize {
        (self.height() / 16) as usize
    }
}
