# Read plain fixture paths and count added bytes independently from the Rust reader.
function skip(name) {
    if (fixed || mode == "content" || mode == "wrong" || mode == "missing") return 0
    if (mode == "plain" && pass == 3) return 1
    if (mode == "partial" && pass == 3) return name ~ /\/1\.txt$/
    if (mode == "messages") return name ~ /\/commit-message\//
    return name ~ /\.omit$/ || name ~ /\/away\//
}

function finding(value, digit,    fingerprint, i) {
    for (i = 0; i < 64; i++) fingerprint = fingerprint digit
    if (hits++) printf ","
    printf "{\"rule_id\":\"sample\",\"description\":\"test\",\"confidence\":\"high\","
    printf "\"location\":{\"path\":\"%s\",\"start_line\":%d},", path, line
    printf "\"attributes\":{\"git.sha\":\"%s\"},", commit
    printf "\"match\":{\"fingerprint\":\"%s\",\"value\":\"%s\"}}", fingerprint, value
}

BEGIN { if (!fixed) printf "{\"schema_version\":\"1\",\"findings\":[" }

/^\\ No newline/ { if (counted) bytes--; counted = 0; next }
{ counted = 0 }
old || added {
    op = substr($0, 1, 1)
    if (op != "+") old--
    if (op != "-") { line++; added-- }
    if (op != "+") next
    if (skip(path) || (mode == "content" && $0 == "+detect this line")) next
    bytes += length($0)
    counted = 1
    if (fixed) next
    if ($0 == "+detect this line") finding("detect1" "_this_line", "c")
    if (mode != "blind" && $0 ~ /^\+ghp_[a-zA-Z0-9]+$/ && length($0) == 41)
        finding(substr($0, 2), "d")
    next
}
/^commit / { commit = $2 }
/^\+\+\+ / { path = substr($0, 7); sub(/\t$/, "", path) }
/^@@ / {
    n = split(substr($2, 2), a, ","); old = (n == 1 ? 1 : a[2] + 0)
    n = split(substr($3, 2), b, ","); added = (n == 1 ? 1 : b[2] + 0)
    line = b[1] - 1
}

END {
    if (fixed) {
        print bytes + 0
        exit
    }
    printf "],\"scan\":{\"betterleaks_version\":\"2\",\"state\":\"complete\","
    if (mode != "missing") printf "\"bytes_scanned\":%d,", bytes + (mode == "wrong")
    printf "\"num_findings\":%d}}\n", hits
}
