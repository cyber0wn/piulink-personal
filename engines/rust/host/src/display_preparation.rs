use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Preparation {
    Verify,
    Active,
    Primary,
    Only,
}

impl Preparation {
    pub(crate) fn read(value: Option<&str>) -> Option<Self> {
        match value {
            Some("verify_only") => Some(Self::Verify),
            Some("ensure_active") => Some(Self::Active),
            Some("ensure_primary") => Some(Self::Primary),
            Some("ensure_only_display") => Some(Self::Only),
            _ => None,
        }
    }
}

pub(crate) fn loses_output<T: Ord>(before: &[Vec<T>], after: &[Vec<T>]) -> bool {
    let retained: BTreeSet<_> = after.iter().flatten().collect();
    before.iter().flatten().any(|output| !retained.contains(output))
}

pub(crate) fn prepare<T: Clone + Ord>(
    mode: Preparation,
    requested: Option<&T>,
    primary: &BTreeSet<T>,
    mut groups: Vec<Vec<T>>,
) -> Option<(Vec<Vec<T>>, T, BTreeSet<T>)> {
    let target = requested.or_else(|| primary.first())?.clone();
    match mode {
        Preparation::Verify => {}
        Preparation::Only if requested.is_none() => groups = vec![primary.iter().cloned().collect()],
        Preparation::Only => groups = vec![vec![target.clone()]],
        Preparation::Active | Preparation::Primary => {
            if !groups.iter().any(|group| group.contains(&target)) {
                groups.push(vec![target.clone()]);
            }
        }
    }
    let additional = groups
        .iter()
        .filter(|group| group.contains(&target))
        .flatten()
        .filter(|&device| *device != target)
        .cloned()
        .collect();
    Some((groups, target, additional))
}
