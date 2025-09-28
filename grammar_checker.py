
import argparse
import sys
import os

# Add the project root to the Python path
project_root = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, project_root)

from binscheme_parser.parser import load
from lark import LarkError

def check_grammar(file_path):
    """
    Checks the grammar of a .binscheme file.
    """
    try:
        load(file_path)
        
        print(f"'{file_path}' has a valid grammar.")
        return True
    except FileNotFoundError:
        print(f"Error: File not found at '{file_path}'")
        return False
    except LarkError as e:
        print(f"Grammar error in '{file_path}':\n{e}")
        return False
    except Exception as e:
        print(f"An unexpected error occurred: {e}")
        return False

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check the grammar of a .binscheme file.")
    parser.add_argument("file_path", help="The path to the .binscheme file.")
    args = parser.parse_args()
    
    check_grammar(args.file_path)
