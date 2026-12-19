use super::*;
use fastgate_run::case::Reported;

#[derive(Default)]
struct Kept(Vec<CaseId>);

impl ResultSink for Kept {
    fn case(&mut self, result: CaseResult) {
        self.0.push(result.id);
    }
}

fn binary(id: &str) -> Arc<Binary> {
    Arc::new(Binary {
        id: id.into(),
        executable: format!("/bin/{id}"),
        cwd: "/".into(),
        env: Vec::new(),
    })
}

fn ended(id: &str, binary: &Arc<Binary>) -> Msg {
    let row = CaseResult {
        id: CaseId(id.into()),
        reported: Reported::Passed,
        duration: None,
        cpu: None,
        peak_bytes: None,
        at_most: None,
        output: String::new(),
        output_bytes_dropped: 0,
        message: None,
        earlier: Vec::new(),
        retries: Some(0),
        retry_count_unknown: false,
        whole: false,
        replayed: fastgate_run::Replay::No,
        rested: false,
    };
    let done = Completed {
        row: Some(row),
        faults: Vec::new(),
    };
    Msg::Done(Box::new(done), false, Arc::clone(binary))
}

fn ids(names: &[&str]) -> Vec<CaseId> {
    names.iter().map(|name| CaseId((*name).into())).collect()
}

fn kept(run: &Run) -> Vec<CaseId> {
    run.rows.iter().map(|row| row.id.clone()).collect()
}

#[test]
fn cases_that_end_before_the_feeders_word_are_held_until_it_releases_them() {
    let (mut reader, mut run, mut sink) = (Reader::default(), Run::default(), Kept::default());
    let early = binary("early");
    reader.read(ended("one", &early), &mut run, &mut sink);
    assert!(
        run.rows.is_empty() && sink.0.is_empty(),
        "nothing counts unvouched"
    );
    reader.read(Msg::Release(Vec::new()), &mut run, &mut sink);
    assert_eq!(sink.0, ids(&["one"]));
    reader.read(ended("two", &early), &mut run, &mut sink);
    assert_eq!(
        kept(&run),
        ids(&["one", "two"]),
        "later cases count as they end"
    );
    assert!(!reader.unvouched(true));
}

#[test]
fn a_stale_binarys_cases_never_count_before_or_after_the_release() {
    let (mut reader, mut run, mut sink) = (Reader::default(), Run::default(), Kept::default());
    let (stale, sound) = (binary("stale"), binary("sound"));
    reader.read(ended("old", &stale), &mut run, &mut sink);
    reader.read(ended("kept", &sound), &mut run, &mut sink);
    reader.read(Msg::Release(vec![Arc::clone(&stale)]), &mut run, &mut sink);
    reader.read(ended("old-again", &stale), &mut run, &mut sink);
    reader.read(ended("later", &sound), &mut run, &mut sink);
    assert_eq!(sink.0, ids(&["kept", "later"]));
    assert_eq!(kept(&run), ids(&["kept", "later"]));
    assert!(!reader.unvouched(true));
}

#[test]
fn a_discard_drops_every_held_and_later_case() {
    let (mut reader, mut run, mut sink) = (Reader::default(), Run::default(), Kept::default());
    let early = binary("early");
    reader.read(ended("held", &early), &mut run, &mut sink);
    reader.read(Msg::Discard, &mut run, &mut sink);
    reader.read(ended("after", &early), &mut run, &mut sink);
    assert!(run.rows.is_empty() && sink.0.is_empty());
    assert!(reader.unvouched(true));
}

#[test]
fn held_cases_with_no_release_or_a_feeder_with_no_word_are_unvouched() {
    let (mut reader, mut run, mut sink) = (Reader::default(), Run::default(), Kept::default());
    reader.read(ended("held", &binary("early")), &mut run, &mut sink);
    assert!(
        reader.unvouched(true),
        "a case ended and the feeder never vouched for it"
    );
    assert!(
        Reader::default().unvouched(false),
        "the feeder gave no word"
    );
    assert!(
        !Reader::default().unvouched(true),
        "nothing ran early and the feeder ended"
    );
}
