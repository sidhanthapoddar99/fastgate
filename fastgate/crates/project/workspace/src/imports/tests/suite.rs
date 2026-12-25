use super::tree;
use crate::imports::suite::Suite::{Python, Web};

#[test]
fn reads_table_web_uncertainty_in_a_dependency_counts_every_file() {
    let mut missed = vec![];
    for code in [
        "import('./value.js')",
        "import /* why */ (path)",
        "const load = require; load(path)",
        "require(variable)",
        "Bun.file(path)",
        "Bun['file'](path)",
        "Bun.plugin({})",
        "import fs from 'node:fs'",
        "readFileSync('data')",
        "require('child_process')",
        "import './data.txt'",
        "import '@missing/lib'",
        "import './built'",
        "import './escaped\\x2ejs'",
        "export * from './foo.json'",
        "import.meta.glob('*.js')",
        "new Worker(url)",
        "eval(code)",
        "test.toMatchFileSnapshot(file)",
    ] {
        let sources = tree(&[
            ("x.test.ts", "import './lib';"),
            ("lib.ts", code),
            ("value.js", ""),
            ("package.json", "{}"),
            ("foo.json", "{}"),
            ("data.txt", "ok"),
        ])
        .sources();
        if Web.inputs(&sources).is_some() {
            missed.push(code);
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn reads_table_python_uncertainty_in_a_dependency_counts_every_file() {
    let mut missed = vec![];
    for code in [
        "import importlib",
        "from importlib import import_module as load",
        "__import__('x')",
        "from pathlib import Path",
        "open ('path')",
        "os.listdir(path)",
        "os.popen(cmd)",
        "pytest_plugins = ['custom']",
        "import subprocess",
        "exec(script)",
        "import runpy",
        "from pkg import *",
        "import a \\\n as b",
        "from pkg import (one, two)",
    ] {
        let sources = tree(&[("tests/test_a.py", "import lib"), ("lib.py", code)]).sources();
        if Python.inputs(&sources).is_some() {
            missed.push(code);
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn reads_table_setup_plugins_aliases_and_custom_collection_count_every_file() {
    let mut missed = vec![];
    for (suite, test, path, body) in [
        (Python, "test_x.py", "tests/conftest.py", ""),
        (
            Python,
            "test_x.py",
            "pyproject.toml",
            "[tool.pytest.ini_options]\naddopts = '-p plugin'",
        ),
        (
            Python,
            "test_x.py",
            "pytest.ini",
            "[pytest]\npython_files = check*.py",
        ),
        (Web, "a.test.ts", "jest.config.js", "module.exports = {}"),
        (Web, "a.test.ts", "vitest.config.ts", "export default {}"),
        (Web, "a.test.ts", "setupTests.ts", ""),
        (
            Web,
            "a.test.ts",
            "bunfig.toml",
            "[test]\npreload = './init.ts'",
        ),
        (
            Web,
            "a.test.ts",
            "package.json",
            r#"{"jest":{"setupFiles":["./init.ts"]}}"#,
        ),
        (
            Web,
            "a.test.ts",
            "tsconfig.json",
            r#"{"compilerOptions":{"paths":{"alias":["./other.ts"]}}}"#,
        ),
    ] {
        let sources = tree(&[(test, ""), (path, body)]).sources();
        if suite.inputs(&sources).is_some() {
            missed.push(path);
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn reads_table_requires_known_tests_and_readable_sources() {
    let mut sources = tree(&[("value.ts", "")]).sources();
    assert!(Web.inputs(&sources).is_none());
    sources.tests.insert("value.ts".to_owned());
    sources.files.insert("value.ts".to_owned(), Some(&[255]));
    assert!(Web.inputs(&sources).is_none());
}

#[test]
fn reads_table_a_module_the_scan_did_not_recognize_still_counts() {
    let mut missed = vec![];
    for (suite, test, statement, other) in [
        (Python, "test_a.py", "import pkg . item", "pkg/item.py"),
        (Python, "pkg/test_a.py", "import item", "pkg/item.py"),
        (
            Python,
            "test_a.py",
            "from pkg.sub import item",
            "pkg/__init__.py",
        ),
        (Web, "a.test.js", "import './data'", "data.json"),
        (Web, "a.test.js", "import './raw'", "raw"),
        (Web, "a.test.js", "import './foo.js'", "foo.ts"),
        (Web, "a.test.js", "import './thing'", "thing/index.ts"),
    ] {
        let sources = tree(&[(test, statement), (other, ""), ("foo.js", "")]).sources();
        if suite
            .inputs(&sources)
            .is_some_and(|files| !files.contains(other))
        {
            missed.push(other);
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn reads_table_nonstandard_file_loading_is_uncertain() {
    for (suite, test, text) in [
        (
            Python,
            "test_x.py",
            "import pkgutil\npkgutil.get_data('pkg','path')",
        ),
        (Python, "test_x.py", "import os\nos.stat('data')"),
        (
            Python,
            "test_x.py",
            "import sys\nsys.meta_path.append(plugin)",
        ),
        (
            Web,
            "x.test.js",
            "import {test} from 'bun:test'; import(path);",
        ),
        (
            Web,
            "x.test.js",
            "import { test } from 'bun:test'; const val = require('./ok'); import(path);",
        ),
        (Web, "x.test.js", "const x = new URL('data', location.href)"),
        (Web, "x.test.js", "const x = process.getBuiltinModule('fs')"),
    ] {
        let sources = tree(&[(test, text), ("ok.ts", "")]).sources();
        assert!(suite.inputs(&sources).is_none(), "{text}");
    }
}

#[test]
fn reads_table_file_access_through_a_module_alias_stays_broad() {
    for code in [
        "from os import stat as info\ninfo('data')",
        "import sqlite3 as db\ndb.connect('data')",
        "from builtins import __dict__ as env",
        "import zipfile\nzipfile.ZipFile('data')",
        "import sys as runtime\nruntime.meta_path.clear()",
        "import numpy\nnumpy.genfromtxt('data')",
    ] {
        let sources = tree(&[("test_x.py", code)]).sources();
        assert!(Python.inputs(&sources).is_none(), "{code}");
    }
}

#[test]
fn reads_table_plain_test_names_always_count() {
    for (suite, file) in [
        (Python, "foo_test.py"),
        (Python, "test_foo.py"),
        (Web, "dir/spec.js"),
        (Web, "x-test.ts"),
        (Web, "__tests__/abc.tsx"),
        (Web, "x.spec.mts"),
        (Web, "x.test.cts"),
    ] {
        assert!(suite.test(file), "{file}");
    }
}

#[test]
fn reads_table_only_accepts_local_python_imports_and_plain_web_calls() {
    let mut missed = Vec::new();
    for (suite, file, cases) in [
        (
            Python,
            "test_a.py",
            &[
                "from configparser import ConfigParser",
                "import xml.etree.ElementTree as et",
                "import linecache",
                "import doctest",
                "import unittest",
                "from logging.config import fileConfig",
                "import my_unknown_package",
                "from helpers import unknown",
                "compile('x', '', 'exec')",
                "globals()",
                "vars()",
                "locals()",
                "from pytest import main",
            ][..],
        ),
        (
            Web,
            "a.test.ts",
            &[
                "jest.createMockFromModule(variable)",
                "jest.genMockFromModule(variable)",
                "jest.setMock(path, factory)",
                "module.constructor._load(path, module)",
                "process.dlopen(module, path)",
                "fetch ('file:///path')",
                "const f = fetch; f(file)",
                "globalThis['fetch'](file)",
                "vi.doMock(variable)",
                "new UnknownLoader(path)",
                "unknownGlobal(input)",
                "const read = unknownGlobal",
            ][..],
        ),
    ] {
        for code in cases {
            if suite.inputs(&tree(&[(file, *code)]).sources()).is_some() {
                missed.push(*code);
            }
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn reads_table_setup_can_register_pytest11() {
    let sources = tree(&[
        ("test_a.py", "def test_a(): pass"),
        (
            "setup.py",
            "from setuptools import setup\nsetup(entry_points={'pytest11':['h = app.hooks']})",
        ),
    ])
    .sources();
    assert!(Python.inputs(&sources).is_none());
}

#[test]
fn reads_table_reexports_and_python_formatted_strings_cannot_hide_calls() {
    let mut missed = Vec::new();
    for (suite, file, code) in [
        (
            Python,
            "test_a.py",
            r#"def test_a(): assert f"{open('x').read()}""#,
        ),
        (Python, "test_a.py", "value = f'{unknown()}'"),
        (
            Web,
            "a.test.ts",
            "export {fetch} from './dep';\nfetch('local');",
        ),
        (
            Web,
            "a.test.ts",
            "import {load} from 'vitest';\nload('name');",
        ),
    ] {
        let tree = tree(&[
            (file, code),
            ("dep.ts", "export const fetch = 1;"),
            ("package.json", r#"{"dependencies":{"vitest":"*"}}"#),
        ]);
        if suite.inputs(&tree.sources()).is_some() {
            missed.push(code);
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

#[test]
fn reads_table_does_not_treat_an_extensionless_script_as_plain_data() {
    let files = tree(&[
        ("a.test.js", "const val = require('./raw');"),
        ("raw", "module.exports = process.env.X;"),
    ]);
    assert!(Web.inputs(&files.sources()).is_none());
}

/// Only the names decide it, so a caller asks before it reads thousands of files.
#[test]
fn a_config_of_the_tool_leaves_nothing_to_scan_by_its_name_alone() {
    let names = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
    let plain: Vec<String> = names(&["a.test.ts", "lib/a.ts", "package.json"]);
    assert!(Web.may_scan(plain.iter()));
    for config in ["web/vite.config.ts", "tsconfig.json", "lib/setup.ts"] {
        let all = [plain.clone(), names(&[config])].concat();
        assert!(!Web.may_scan(all.iter()), "{config}");
    }
    assert!(!Python.may_scan(names(&["test_a.py", "conftest.py"]).iter()));
}
