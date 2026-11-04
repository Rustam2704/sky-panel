#!/bin/sh
# builds the C++ harness against the installed Qt 6.12 (private API)
cd "$(dirname "$0")" || exit 1
Q=/usr/include/qt6
g++ -std=c++17 -O2 -fPIC -ffp-contract=off -o harness harness.cpp \
  -I$Q -I$Q/QtGui -I$Q/QtCore -I$Q/QtGui/6.12.0 -I$Q/QtGui/6.12.0/QtGui -I$Q/QtCore/6.12.0 -I$Q/QtCore/6.12.0/QtCore \
  -lQt6Gui -lQt6Core
