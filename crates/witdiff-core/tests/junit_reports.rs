//! Rules for consuming structured evidence without manufacturing counts or IDs.
use witdiff_core::report::{failures_in_changed_tests, parse_junit};

#[test]
fn reads_only_real_junit_elements_and_exact_attributes() {
    let xml = r#"<j:testsuites xmlns:j="urn:example:junit" xmlns:meta="urn:example:annotation">
      <j:testsuite>
        <j:testcase classname="Display" name = "first &amp; second" file="tests/two.py">
          <j:error message="oops"/>
        </j:testcase>
        <j:testcase name="passed">
          <j:system-out><![CDATA[<failure/>]]></j:system-out>
          <meta:failure/>
        </j:testcase>
        <!-- <testcase name="not-a-case"><error/></testcase> -->
        <j:testcase name="not run"><j:skipped/></j:testcase>
      </j:testsuite>
    </j:testsuites>"#;
    let e = parse_junit(xml).unwrap();
    assert_eq!((e.executed, e.passed, e.failed, e.skipped), (3, 1, 1, 1));
    assert_eq!(e.discovered, None); // No framework discovery count.
    assert_eq!(e.failed_tests[0].name, "first & second");
    assert_eq!(e.failed_tests[0].file.as_deref(), Some("tests/two.py"));
    assert!(e.complete);
}

#[test]
fn sums_leaf_summaries_and_does_not_invent_missing_identities() {
    let xml = r#"<testsuites><testsuite tests="5">
       <testsuite tests="3" errors="1" skipped="1"/>
       <testsuite tests="2"><testcase name="a"/>
         <testcase name="b" file="tests/b.py"><failure/></testcase></testsuite>
     </testsuite><testsuite tests="0"/></testsuites>"#;
    let e = parse_junit(xml).unwrap();
    assert_eq!((e.executed, e.passed, e.failed, e.skipped), (5, 2, 2, 1));
    assert_eq!(e.discovered, Some(5));
    assert_eq!(e.failed_tests.len(), 1);
    assert_eq!(
        failures_in_changed_tests(&e, &["tests/b.py".into()]),
        Some(true)
    );
    assert_eq!(failures_in_changed_tests(&e, &["other.py".into()]), None);
    let e = parse_junit(r#"<testsuite tests="0"/>"#).unwrap();
    assert_eq!(e.discovered, Some(0));
    assert_eq!(e.executed, 0);
}

#[test]
fn an_unmapped_class_is_not_an_unrelated_file() {
    let xml = r#"<testsuite>
      <testcase classname="pkg.Display" name="first"><error/></testcase>
      <testcase file="tests/right.py" name="second"><error/><failure/></testcase>
    </testsuite>"#;
    let e = parse_junit(xml).unwrap();
    assert_eq!(e.failed, 2);
    assert_eq!(e.failed_tests[0].name, "first");
    assert!(e.failed_tests[0].file.is_none());
    assert_eq!(
        failures_in_changed_tests(&e, &["tests/right.py".into()]),
        Some(true)
    );
    assert_eq!(
        failures_in_changed_tests(&e, &["tests/other.py".into()]),
        None
    );
}

#[test]
fn empty_unknown_inconsistent_or_truncated_is_not_a_zero_test_report() {
    for xml in [
        "<testsuite/>",
        "<testsuite><testcase/>",
        "<report><testsuite tests='0'/></report>",
        "<testsuites><testsuite tests='0'/></testsuites> trailing</testcase>",
        "<testsuite tests='3'><testcase/></testsuite>",
        "<testsuite tests='one'/>",
        "<testsuite tests='1' failures='2'/>",
    ] {
        assert!(parse_junit(xml).is_none(), "{xml}");
    }
}

#[test]
fn oversized_report_is_unknown_and_removed_by_collect() {
    use witdiff_core::{framework::TestFramework, report::collect};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.xml");
    std::fs::File::create(&path)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    assert!(collect(&path, TestFramework::Cargo).is_none());
    assert!(!path.exists());
}
