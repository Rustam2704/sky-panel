#!/bin/sh
cd "$(dirname "$0")" || exit 1
Q=/usr/include/qt6
g++ -std=c++17 -O2 -fPIC -ffp-contract=off -o harness harness.cpp -I$Q -I$Q/QtGui -I$Q/QtCore -lQt6Gui -lQt6Core
