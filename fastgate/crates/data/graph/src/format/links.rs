//! Which name hangs on which. The links run forward only: from a work to what it read, found and
//! made. The other direction is made from them when somebody asks, because it decides nothing.

use crate::format::bytes::{Bytes, each_in_list, put, put_list, put_sized};

/// The first number is the name of the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Link {
    Read(u32, u32),
    Found(u32, u32),
    Made(u32, u32),
}

impl Link {
    fn parts(self) -> (u32, usize, u32) {
        match self {
            Self::Read(name, set) => (name, 0, set),
            Self::Found(name, set) => (name, 1, set),
            Self::Made(name, output) => (name, 2, output),
        }
    }

    fn new(name: u32, way: usize, to: u32) -> Self {
        [Self::Read, Self::Found, Self::Made][way](name, to)
    }
}

/// Cuts the links into blocks. Each one can be read alone.
pub(crate) fn put_links(links: &mut Vec<Link>, block: usize, mut each: impl FnMut(&[u8])) {
    links.sort_unstable_by_key(|link| link.parts());
    links.dedup();
    let (mut out, mut list, mut end) = (Vec::new(), Vec::new(), 0);
    for of_name in links.chunk_by(|a, b| a.parts().0 == b.parts().0) {
        let name = of_name[0].parts().0;
        put(&mut out, u64::from(name - end));
        end = name;
        for way in 0..3 {
            let to = of_name.iter().map(|link| link.parts());
            let to: Vec<u32> = to.filter(|p| p.1 == way).map(|p| p.2).collect();
            list.clear();
            put_list(&mut list, &to);
            put_sized(&mut out, &list);
        }
        if out.len() >= block {
            each(&out);
            out.clear();
            end = 0;
        }
    }
    if !out.is_empty() {
        each(&out);
    }
}

pub(crate) fn read_links(block: &[u8], links: &mut Vec<Link>) -> Option<()> {
    let (mut bytes, mut name) = (Bytes(block), 0u32);
    while !bytes.is_empty() {
        name = name.checked_add(bytes.small()?)?;
        for way in 0..3 {
            let to = Bytes(bytes.sized()?);
            each_in_list(to, |to| links.push(Link::new(name, way, to)))?;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_come_back_from_blocks_of_any_size() {
        let mut links: Vec<Link> = (0..500)
            .flat_map(|n| {
                [
                    Link::Made(n * 3, n),
                    Link::Read(n * 3, 7),
                    Link::Read(n * 3, n + 9),
                ]
            })
            .collect();
        links.push(Link::Found(4, 1));
        links.push(Link::Found(4, 1));
        for size in [1, 100, 1 << 20] {
            let mut back = Vec::new();
            put_links(&mut links, size, |block| {
                read_links(block, &mut back).expect("whole");
            });
            assert_eq!(back, links);
        }
    }
}
