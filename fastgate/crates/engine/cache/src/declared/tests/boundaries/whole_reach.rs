//! A target that may read any file Git lists in its reach counts each one, through a look
//! extended to that reach in the same moment.

use super::*;

/// The key's parts of check `t` that reaches all it owns, taken through the extended look.
fn reaching(root: &Path) -> Result<[(&'static str, [u8; 32]); 3], Unkeyable> {
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Sees::Everything;
    request.around.reach_all = true;
    let at = boundary_look(&request)?;
    let wide = at.reaching_all(request.project, asked(&request), deadline())?;
    let wide = wide.expect("the boundary's look leaves docs out");
    // The look of a moment is extended once, whoever asks.
    let again = at.reaching_all(request.project, asked(&request), deadline())?;
    assert!(Arc::ptr_eq(&wide, &again.expect("the same look")));
    assert!(
        wide.reaching_all(request.project, asked(&request), deadline())?
            .is_none()
    );
    let mut inputs = collect_shared_verdict(&request, &Derived::default(), &wide, deadline())?;
    inputs.scope_to_boundary(&request, asked(&request), &wide.outputs(&request)?)?;
    let whole = inputs.whole();
    assert!(whole.unlisted(whole.ignored()).reach);
    Ok(inputs.whole().parts())
}

#[test]
fn every_listed_file_in_the_reach_counts_and_none_outside_it() {
    let repo = fixture();
    let root = repo.path();
    let first = reaching(root).unwrap();
    for path in ["README.md", "server/api.go"] {
        fs::write(root.join(path), "other").unwrap();
        assert_eq!(reaching(root).unwrap(), first, "{path}");
    }
    // The boundary's default filter leaves these out of a target that names what it reads.
    for path in ["front/README.md", "front/docs/guide.txt", "front/main.rs"] {
        fs::write(root.join(path), "other").unwrap();
        assert_ne!(reaching(root).unwrap(), first, "{path}");
        fs::write(root.join(path), path).unwrap();
    }
}

#[test]
fn a_look_that_was_not_extended_keeps_no_key() {
    let repo = fixture();
    let project = project(repo.path());
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Sees::Everything;
    request.around.reach_all = true;
    let at = boundary_look(&request).unwrap();
    let mut inputs =
        collect_shared_verdict(&request, &Derived::default(), &at, deadline()).unwrap();
    let why = inputs
        .scope_to_boundary(&request, asked(&request), &at.outputs(&request).unwrap())
        .expect_err("the look lacks the docs' bytes");
    assert!(why.0.contains("missing boundary input"), "{}", why.0);
}

/// The extended look starts from the look its moment already has, so it asks Git nothing and reads
/// no index, in its first moment and in the moment after. The moment after names a doc that moved,
/// which the boundary's own look does not see.
#[test]
fn the_extended_look_asks_git_nothing_and_names_what_moved() {
    let repo = fixture();
    let root = repo.path();
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Sees::Everything;
    request.around.reach_all = true;
    let at = boundary_look(&request).unwrap();
    let looks = crate::files::tests::asked();
    let wide = at
        .reaching_all(request.project, asked(&request), deadline())
        .unwrap();
    assert!(wide.expect("an extended look").moved().is_empty());
    assert_eq!(crate::files::tests::asked(), looks, "the first moment");
    fs::write(root.join("front/README.md"), "edited").unwrap();
    let next = at.next(deadline()).unwrap();
    let looks = crate::files::tests::asked();
    let wide = next
        .reaching_all(request.project, asked(&request), deadline())
        .unwrap();
    assert_eq!(crate::files::tests::asked(), looks, "the moment after");
    let doc = PathBuf::from("front/README.md");
    assert!(!next.moved().contains(&doc));
    assert_eq!(*wide.expect("an extended look").moved().as_slice(), [doc]);
}

#[test]
fn computed_consumers_share_one_complete_look_but_confirm_again() {
    let repo = fixture();
    let root = repo.path();
    let project = project(root);
    let request = request_for_project(&project, &project.root, &[]);
    let before = boundary_look(&request).unwrap();
    let full = |moment: &Listing<'_>| {
        let asked = crate::files::tests::asked();
        let one = moment.checkout(deadline()).unwrap().unwrap();
        let two = moment.checkout(deadline()).unwrap().unwrap();
        assert!(Arc::ptr_eq(&one, &two), "one scan per moment");
        assert_eq!(
            crate::files::tests::asked(),
            asked,
            "no extra Git or index read"
        );
        assert_eq!(one.files().hashed(), two.files().hashed());
        Arc::clone(one.files())
    };
    let first = full(&before);
    assert!(first.hashed() > before.files().hashed());
    let path = Path::new("server/api.go");
    fs::write(root.join(path), "changed").unwrap();
    let next = before.next(deadline()).unwrap();
    let after = full(&next);
    assert!(!Arc::ptr_eq(&first, &after));
    assert_ne!(first.file(path), after.file(path));
    assert_eq!(
        next.checkout(deadline())
            .unwrap()
            .unwrap()
            .moved()
            .as_slice(),
        [path]
    );
}

/// The scoped look of a moment, its whole-reach widening and the full checkout are views of one
/// observation, so Git lists what it ignores once for all of them, even when they ask at once. The
/// moment after asks again and sees an ignored file that appeared, though no listed file moved.
#[test]
fn the_views_of_one_moment_share_one_ignored_inventory() {
    let repo = fixture();
    let root = repo.path();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    fs::write(root.join("front/old.log"), "old").unwrap();
    let project = project(root);
    let mut request = request_for_project(&project, &project.root, &[]);
    request.over = Sees::Everything;
    request.around.reach_all = true;
    let at = boundary_look(&request).unwrap();
    let wide = at
        .reaching_all(request.project, asked(&request), deadline())
        .unwrap();
    let wide = wide.expect("the boundary's look leaves docs out");
    let full = at.checkout(deadline()).unwrap().expect("a scoped look");
    let views: [&Listing<'_>; 3] = [&at, &wide, &full];
    let inventories: Vec<_> = std::thread::scope(|scope| {
        let asks: Vec<_> = views
            .iter()
            .map(|view| scope.spawn(|| view.ignored_entries(deadline()).unwrap()))
            .collect();
        asks.into_iter().map(|ask| ask.join().unwrap()).collect()
    });
    for other in &inventories[1..] {
        assert!(
            Arc::ptr_eq(&inventories[0], other),
            "one inventory a moment"
        );
    }
    let names = |entries: &crate::files::ignored::Entries| {
        entries
            .iter()
            .map(|(path, _)| path.to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&inventories[0]), ["front/old.log"]);
    fs::write(root.join("front/new.log"), "new").unwrap();
    let next = at.next(deadline()).unwrap();
    let later = next.ignored_entries(deadline()).unwrap();
    assert!(
        !Arc::ptr_eq(&inventories[0], &later),
        "a new moment asks again"
    );
    assert_eq!(names(&later), ["front/new.log", "front/old.log"]);
}
