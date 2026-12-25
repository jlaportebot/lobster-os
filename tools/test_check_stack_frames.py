"""Tests of check-stack-frames.py on hand-written disassembly, each form once."""
import importlib.util
import pathlib
import unittest

SCRIPT = pathlib.Path(__file__).with_name("check-stack-frames.py")
SPEC = importlib.util.spec_from_file_location("check_stack_frames", SCRIPT)
frames = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(frames)

TEXT = """
0000000000001000 <plain>:
    1000:\tstp\tx29, x30, [sp, #-32]!
    1004:\tsub\tsp, sp, #0x40
    1008:\tbl\t2000 <shifted>
    100c:\tadd\tsp, sp, #0x40
    1010:\tldp\tx29, x30, [sp], #32
    1014:\tret

0000000000002000 <shifted>:
    2000:\tsub\tsp, sp, #0x2, lsl #12
    2004:\tsub\tsp, sp, #0x10
    2008:\tb\t3000 <probe_loop>

0000000000003000 <probe_loop>:
    3000:\tsub\tx9, sp, #0x8, lsl #12
    3004:\tsub\tsp, sp, #0x1, lsl #12
    3008:\tcmp\tsp, x9
    300c:\tstr\txzr, [sp]
    3010:\tb.ne\t3004 <probe_loop+0x4>  // b.any
    3014:\tsub\tsp, sp, #0x20
    3018:\tblr\tx8
    301c:\tbl\t4000 <register_amount>

0000000000004000 <register_amount>:
    4000:\tmov\tx9, #0x2000                \t// #8192
    4004:\tmovk\tx9, #0x1, lsl #16
    4008:\tsub\tsp, sp, x9
    400c:\tbl\t1000 <plain>

0000000000005000 <unrolled>:
    5000:\tsub\tsp, sp, #0x1, lsl #12
    5004:\tstr\txzr, [sp]
    5008:\tsub\tsp, sp, #0x1, lsl #12
    500c:\tstr\txzr, [sp]

0000000000006000 <dynamic>:
    6000:\tsub\tsp, sp, x1

0000000000007000 <OUTLINED_FUNCTION_1>:
    7000:\tsub\tsp, sp, #0x1, lsl #12
    7004:\tstr\txzr, [sp]
    7008:\tret

0000000000008000 <outlined_prologue>:
    8000:\tbl\t7000 <OUTLINED_FUNCTION_1>
    8004:\tsub\tsp, sp, #0x30
"""


class StackFrames(unittest.TestCase):
    def setUp(self):
        self.functions = frames.parse(TEXT)

    def test_every_form_is_counted_once(self):
        sizes = {name: f.frame for name, f in self.functions.items()}
        self.assertEqual(sizes, {
            "plain": 96, "shifted": 8208, "probe_loop": 32800,
            "register_amount": 0x12000, "unrolled": 8192, "dynamic": 0,
            "OUTLINED_FUNCTION_1": 0, "outlined_prologue": 4144,
        })

    def test_unknown_amount_and_large_frames_fail(self):
        names = [f.name for f in frames.too_large(self.functions, 4096, [])]
        self.assertEqual(names, ["register_amount", "probe_loop", "shifted",
                                 "unrolled", "outlined_prologue", "dynamic"])

    def test_allow_list_gives_its_own_limit(self):
        allow = [("^probe", 40000, "test")]
        names = [f.name for f in frames.too_large(self.functions, 4096, allow)]
        self.assertNotIn("probe_loop", names)

    def test_deepest_chain_reports_recursion(self):
        total, path, recursive = frames.deepest_chain(self.functions, "plain")
        self.assertEqual(path, ["plain", "shifted", "probe_loop", "register_amount"])
        self.assertEqual(total, 96 + 8208 + 32800 + 0x12000)
        self.assertEqual(recursive, ["plain"])

    def test_symbol_found_by_path_suffix(self):
        functions = {"lobster_os::kernel_main::h0123456789abcdef": None}
        self.assertIsNotNone(frames.find_symbol(functions, "kernel_main"))


if __name__ == "__main__":
    unittest.main()
