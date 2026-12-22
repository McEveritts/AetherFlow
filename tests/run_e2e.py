#!/usr/bin/env python3
"""
AetherFlow v4.1.0 Live E2E Test Suite Entrypoint
Usage:
  python3 tests/run_e2e.py --mode live --url http://localhost:8080
  python3 tests/run_e2e.py --mode live --url http://localhost:8080 --tier 1
  python3 tests/run_e2e.py --mode live --url http://localhost:8080 --feature F01
"""
import sys
import os

# Add project root to sys.path
sys.path.insert(0, os.path.abspath(os.path.join(os.path.dirname(__file__), "..")))

from tests.e2e.runner import main

if __name__ == "__main__":
    main()
