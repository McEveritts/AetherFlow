"""
Tier 1 Feature Coverage Aggregator
Exports live-HTTP API test cases retained for full-stack E2E verification.
"""

from .test_f01_to_f06_backend_api import get_tests as get_f01_to_f06_tests


def get_tier1_tests():
    return list(get_f01_to_f06_tests())
