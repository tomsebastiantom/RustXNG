"""Compare the Sang match threshold with the Rust implementation."""

from pathlib import Path
from subprocess import check_output, run
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent


def main():
    source = (HERE.parents[1] / "src/localindex.rs").read_text()
    start = source.index("fn required_matches(")
    rust = source[start:source.index("\n}", start) + 2]
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        reference = root / "reference"
        sang = root / "matches"
        program = root / "reference.rs"
        program.write_text(rust + """
fn main() {
    for arg in std::env::args().skip(1) {
        println!("{}", required_matches(arg.parse().unwrap()));
    }
}
""")
        run(["rustc", program, "-o", reference], check=True)
        run(["sangc", "v2", "build", HERE / "required_matches.sg", "-o", sang], check=True)
        counts = [*range(1025), 2**31, 2**32, (2**64 - 1) // 3]
        expected = check_output([reference, *map(str, counts)]).splitlines()
        for count, value in zip(counts, expected, strict=True):
            actual = check_output([sang, str(count)]).strip()
            if actual != value:
                raise SystemExit(f"{count}: Rust={value!r}, Sang={actual!r}")
        print(f"{len(counts)} cases matched")


if __name__ == "__main__":
    main()
