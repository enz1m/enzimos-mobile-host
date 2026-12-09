#!/bin/bash
# Host test of the MMS PDU codec (android/.../MmsPdu.java is plain Java): send-req round trip,
# notification-ind and retrieve-conf parsing.
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
T=$(mktemp -d)
mkdir -p $T/src/dev/enzim/mobile
cp $ROOT/android/src/main/java/dev/enzim/mobile/MmsPdu.java $ROOT/tests/MmsPduTest.java $T/src/dev/enzim/mobile/
javac -d $T/out $T/src/dev/enzim/mobile/*.java
java -cp $T/out dev.enzim.mobile.MmsPduTest
rm -rf $T
