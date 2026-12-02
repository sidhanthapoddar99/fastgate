//! Read complete, ordered responses before handing cases to the existing selection parser.

use super::{Answer, LIMIT, Output, incomplete, protocol};

pub(super) fn parse(
    output: &Output,
    first: usize,
    count: usize,
) -> Result<Vec<Answer>, protocol::Failure> {
    if output.code != Some(0) || !output.stderr.is_empty() {
        return Err(relay_failure(output, first, count));
    }
    let mut frames = Frames(output.stdout.as_str());
    if frames.header::<1>("batch") != Some([count]) {
        return Err(incomplete(first, "returned an invalid request count"));
    }
    let Some([catalog_len, setup_len]) = frames.header("catalog") else {
        return Err(incomplete(first, "returned an invalid declaration frame"));
    };
    let (Some(catalog), Some(setup)) = (frames.take(catalog_len), frames.take(setup_len)) else {
        return Err(incomplete(first, "returned a truncated declaration frame"));
    };
    let (catalog, tail) = protocol::test_catalog(catalog, first)?;
    if !tail.is_empty() {
        return Err(incomplete(
            first,
            "returned trailing data in the declaration frame",
        ));
    }
    let answers = (first..first + count)
        .map(|case| frames.case(case, &catalog, catalog_len, setup))
        .collect::<Result<_, _>>()?;
    if frames.header::<1>("done") != Some([count]) || !frames.0.is_empty() {
        return Err(incomplete(
            first,
            "returned an invalid batch completion record",
        ));
    }
    Ok(answers)
}

fn relay_failure(output: &Output, first: usize, count: usize) -> protocol::Failure {
    if let Some(line) = output.stderr.strip_suffix('\n')
        && let Some((tag, ordinal)) = line.split_once(' ')
        && let Some(case) = number(ordinal).filter(|case| (first..first + count).contains(case))
    {
        match tag {
            "deadline" => return incomplete(case, "passed its deadline"),
            "limit" => return incomplete(case, "did not return bounded output"),
            "protocol" => return incomplete(case, "did not return complete output"),
            _ => {}
        }
    }
    incomplete(first, "did not complete its relay")
}

struct Frames<'a>(&'a str);

impl<'a> Frames<'a> {
    fn header<const N: usize>(&mut self, tag: &str) -> Option<[usize; N]> {
        let (line, tail) = self.0.split_once('\n')?;
        self.0 = tail;
        let mut fields = line.split(' ');
        if fields.next()? != tag {
            return None;
        }
        let mut values = [0; N];
        for value in &mut values {
            *value = number(fields.next()?)?;
        }
        fields.next().is_none().then_some(values)
    }

    fn take(&mut self, length: usize) -> Option<&'a str> {
        let (head, tail) = self.0.split_at_checked(length)?;
        self.0 = tail;
        (length <= LIMIT).then_some(head)
    }

    fn case(
        &mut self,
        case: usize,
        catalog: &[&str],
        catalog_len: usize,
        setup: &str,
    ) -> Result<Answer, protocol::Failure> {
        let Some([ordinal, code, returned, count, stdout_len, stderr_len]) = self.header("case")
        else {
            return Err(incomplete(case, "returned an invalid case frame"));
        };
        if ordinal != case {
            return Err(incomplete(case, "returned an unexpected case ordinal"));
        }
        if !matches!((code, returned), (0, 1) | (1, 0)) {
            return Err(incomplete(
                case,
                "returned an invalid selector exit or completion proof",
            ));
        }
        let (Some(stdout), Some(stderr)) = (self.take(stdout_len), self.take(stderr_len)) else {
            return Err(incomplete(case, "returned a truncated case frame"));
        };
        if catalog_len + stdout.len() > LIMIT || setup.len() + stderr.len() > LIMIT {
            return Err(incomplete(case, "did not return bounded output"));
        }
        let diagnostics = [setup, stderr].concat();
        let status = protocol::status(&diagnostics, Some(i32::from(code == 1)), case)?;
        let answer = protocol::test_targets(catalog, stdout, status, case)?;
        protocol::verify_count(count, answer.targets.len(), case)?;
        Ok(answer)
    }
}

fn number(field: &str) -> Option<usize> {
    if field.len() > 1 && field.starts_with('0') || !field.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}
