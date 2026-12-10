import runpy
import unittest
from pathlib import Path


probe = runpy.run_path(str(Path(__file__).with_name("measure-android.py")))


class AndroidMeasurements(unittest.TestCase):
    def test_partial_vulkan_inventory_does_not_invent_a_device(self):
        report = probe["vulkan_devices"]('{"apiVersion":4206592.0,"devices":[{}]}')
        self.assertEqual(report, {
            "loader_api_version": "1.3.0",
            "devices": [],
            "incomplete_device_entries": 1,
        })

    def test_matches_the_exact_probe_surface_in_both_naming_conventions(self):
        package = probe["PACKAGE"]
        aosp = f"SurfaceView[{package}/.ProbeActivity]@0(BLAST)#132833"
        waydroid = f"TID:27#{package}/{package}.ProbeActivity(BLAST)#150"
        other = f"TID:29#{package}.other/.ProbeActivity(BLAST)#151"
        self.assertEqual(probe["choose_layer"](aosp), aosp)
        self.assertEqual(probe["choose_layer"](other + "\n" + waydroid), waydroid)
        self.assertIsNone(probe["choose_layer"](other))

    def test_only_real_actual_present_timestamps_are_counted(self):
        rows = "16666666\n0 0 0\n10 20 30\n10 9223372036854775807 30\n11 20 31"
        self.assertEqual(probe["present_timestamps"](rows), (16666666, {20}))
        self.assertEqual(probe["present_timestamps"](""), (0, set()))


if __name__ == "__main__":
    unittest.main()
