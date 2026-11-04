cmake_minimum_required(VERSION 3.20)
project(vector_text_harness CXX)
set(CMAKE_CXX_STANDARD 17)
find_package(Qt6 REQUIRED COMPONENTS Gui Svg)
# svgread: QImageReader + setScaledSize (the Qt Quick Image path); textdump: QTextLayout glyph ids / positions / ascent / natural rect
add_executable(svgread svgread.cpp)
target_link_libraries(svgread Qt6::Gui Qt6::Svg)
add_executable(textdump textdump.cpp)
target_link_libraries(textdump Qt6::Gui Qt6::Svg)
