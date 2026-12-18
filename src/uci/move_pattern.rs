use crate::common::Move;

pub(super) struct MovePattern<'a> {
    piece: &'a str,
}
impl<'a> MovePattern<'a> {
    pub(super) fn parse(token: &'a str) -> Option<Self> {
        if token.is_empty()
            || !token
                .bytes()
                .all(|c| matches!(c, b'a'..=b'h' | b'1'..=b'8' | b'n' | b'q' | b'r' | b'*'))
        {
            return None;
        }
        Some(Self { piece: token })
    }
    pub(super) fn matches(&self, mv: Move, frc: bool) -> bool {
        matches_pattern(&mv.display(frc), self.piece)
    }
}

fn matches_pattern(value: &str, pattern: &str) -> bool {
    let mut parts = pattern.split('*').peekable();
    let Some(mut remaining) = value.strip_prefix(parts.next().unwrap()) else {
        return false;
    };
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            return remaining.ends_with(part);
        }
        let Some(index) = remaining.find(part) else {
            return false;
        };
        remaining = &remaining[index + part.len()..];
    }
    remaining.is_empty()
}
