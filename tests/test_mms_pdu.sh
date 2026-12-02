#!/bin/bash
# Host test of the MMS PDU codec (android/.../MmsPdu.java is plain Java): send-req round trip,
# notification-ind and retrieve-conf parsing.
set -e
ROOT=$(cd "$(dirname "$0")/.." && pwd)
T=$(mktemp -d)
mkdir -p $T/src/com/example/compositorapp
cp $ROOT/android/src/main/java/com/example/compositorapp/MmsPdu.java $ROOT/tests/MmsPduTest.java $T/src/com/example/compositorapp/
javac -d $T/out $T/src/com/example/compositorapp/*.java
java -cp $T/out com.example.compositorapp.MmsPduTest
rm -rf $T
