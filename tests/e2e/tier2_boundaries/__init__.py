"""
Tier 2 Boundary & Corner Cases Aggregator
Exports live-HTTP adversarial/edge test cases retained for full-stack E2E verification.
"""

from .test_boundaries_api import get_tests as get_b01_to_b06_tests
from .test_boundaries_pipeline import get_tests as get_b32_to_b37_tests


def get_tier2_tests():
    all_tests = []
    all_tests.extend(get_b01_to_b06_tests())
    all_tests.extend(get_b32_to_b37_tests())
    return all_tests
