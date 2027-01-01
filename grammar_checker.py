import argparse
import sys

from binscheme_parser import SchemaError, load


def check_grammar(file_path):
    """Checks a .binscheme file and the files it imports."""
    try:
        load(file_path)
    except (SchemaError, OSError) as e:
        print(f"Error: {e}", file=sys.stderr)
        return False
    print(f"'{file_path}' is a valid schema.")
    return True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check a .binscheme file.")
    parser.add_argument("file_path", help="The path to the .binscheme file.")
    args = parser.parse_args()

    sys.exit(0 if check_grammar(args.file_path) else 1)
