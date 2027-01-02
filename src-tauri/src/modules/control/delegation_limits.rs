use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Budget {
    pub credits: u64,
    pub turns: u32,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Policy<'a> {
    pub per_assignment: Budget,
    pub duration: Duration,
    pub tools: &'a [&'a str],
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Bounds<'a> {
    pub credits: Option<u64>,
    pub turns: Option<u32>,
    pub duration: Option<Duration>,
    pub tools: Option<&'a [&'a str]>,
}

impl Budget {
    pub(super) fn reserve(
        self,
        bounds: Bounds<'_>,
        remaining: Duration,
        policy: Policy<'_>,
    ) -> Option<(Self, Self)> {
        let duration = bounds.duration?;
        let reserved = Self {
            credits: bounds.credits?,
            turns: bounds.turns?,
        };
        if reserved.turns == 0
            || reserved.turns > policy.per_assignment.turns
            || reserved.credits > policy.per_assignment.credits
            || duration.is_zero()
            || duration > policy.duration
            || duration > remaining
            || bounds
                .tools?
                .iter()
                .any(|tool| !policy.tools.contains(tool))
        {
            return None;
        }
        let balance = Self {
            credits: self.credits.checked_sub(reserved.credits)?,
            turns: self.turns.checked_sub(reserved.turns)?,
        };
        Some((balance, reserved))
    }

    pub(super) fn turn(
        self,
        maximum: Option<u64>,
        tool: Option<&str>,
        bounds: Bounds<'_>,
    ) -> Option<Self> {
        let allowed = bounds.tools?;
        if tool.is_some_and(|name| !allowed.contains(&name)) {
            return None;
        }
        Some(Self {
            credits: self.credits.checked_sub(maximum?)?,
            turns: self.turns.checked_sub(1)?,
        })
    }
}
