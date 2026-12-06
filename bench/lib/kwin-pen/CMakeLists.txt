cmake_minimum_required(VERSION 3.20)
project(skybenchpen LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)
find_package(Qt6 REQUIRED COMPONENTS Core DBus Widgets)
find_package(KWin REQUIRED)

add_library(skybenchpen MODULE pen.cpp)
target_link_libraries(skybenchpen PRIVATE KWin::kwin Qt6::Core Qt6::DBus)
set_target_properties(skybenchpen PROPERTIES PREFIX "" LIBRARY_OUTPUT_DIRECTORY "${CMAKE_INSTALL_PREFIX}/kwin/plugins")
