//! Client ↔ server links of mobile bridges (`frameworks::channels`,
//! `cgg_lang::bridges`): React Native native modules and Flutter method
//! channels.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

type Edges = BTreeSet<(String, String, String, String)>;

/// `(caller, callee, via family, resolver)` of every edge, and the entry
/// node names.
fn run(files: &[(&str, &str)]) -> (Edges, Vec<String>) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = tmp.path().join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"]["family"].as_str().unwrap_or("").to_string(),
                e["resolver"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let entries = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|c| c["qualified_name"].as_str())
        .filter(|q| q.starts_with("<framework-entry>::"))
        .map(str::to_string)
        .collect();
    (edges, entries)
}

fn linked(edges: &Edges, from: &str, to: &str, via: &str) -> bool {
    edges.iter().any(|(s, d, v, r)| {
        s.ends_with(from) && d.ends_with(to) && v == via && r == "channel"
    })
}

fn channel_count(edges: &Edges, via: &str) -> usize {
    edges
        .iter()
        .filter(|(_, _, v, r)| v == via && r == "channel")
        .count()
}

const RN_OBJC: &str = r#"#import <React/RCTBridgeModule.h>

@implementation RCTCalendarModule

RCT_EXPORT_MODULE();

RCT_EXPORT_METHOD(createEvent:(NSString *)name location:(NSString *)location)
{
  NSLog(@"%@ %@", name, location);
}

RCT_REMAP_METHOD(find, findWithResolver:(RCTPromiseResolveBlock)resolve rejecter:(RCTPromiseRejectBlock)reject)
{
  resolve(@"x");
}

@end
"#;

const RN_KOTLIN: &str = r#"package com.x

import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReactContextBaseJavaModule
import com.facebook.react.bridge.ReactMethod

class CalendarModule(ctx: ReactApplicationContext) : ReactContextBaseJavaModule(ctx) {
    override fun getName() = NAME

    @ReactMethod
    fun createEvent(name: String, location: String) {
    }

    fun notExported() {}

    companion object {
        const val NAME = "CalendarModule"
    }
}
"#;

const RN_JAVA: &str = r#"package com.x;

import com.facebook.react.bridge.ReactApplicationContext;
import com.facebook.react.bridge.ReactContextBaseJavaModule;
import com.facebook.react.bridge.ReactMethod;

public class ToastModule extends ReactContextBaseJavaModule {
    ToastModule(ReactApplicationContext context) {
        super(context);
    }

    @Override
    public String getName() {
        return "ToastExample";
    }

    @ReactMethod
    public void show(String message, int duration) {
    }
}
"#;

const RN_SWIFT_BRIDGE: &str = r#"#import <React/RCTBridgeModule.h>

@interface RCT_EXTERN_MODULE(Counter, NSObject)
RCT_EXTERN_METHOD(increment:(nonnull NSNumber *)by)
@end
"#;

const RN_SWIFT: &str = r#"import Foundation

@objc(Counter)
class Counter: NSObject {
  @objc func increment(_ by: NSNumber) {
  }
}
"#;

#[test]
fn react_native_js_reaches_native_modules_on_both_platforms() {
    let (e, entries) = run(&[
        ("ios/RCTCalendarModule.m", RN_OBJC),
        ("ios/CounterBridge.m", RN_SWIFT_BRIDGE),
        ("ios/Counter.swift", RN_SWIFT),
        ("android/CalendarModule.kt", RN_KOTLIN),
        ("android/ToastModule.java", RN_JAVA),
        (
            "src/calendar.ts",
            r#"import { NativeModules } from 'react-native';

const { CalendarModule, Counter } = NativeModules;
const Toast = NativeModules.ToastExample;

export function onPress() {
  CalendarModule.createEvent('a', 'b');
}

export async function lookup() {
  return NativeModules.CalendarModule.find();
}

export function toast() {
  Toast.show('hi', 1);
  Counter.increment(1);
}

export function nothing() {
  CalendarModule.notExported();
  CalendarModule.missing();
}
"#,
        ),
        (
            "src/other.ts",
            r#"export function unrelated(CalendarModule: any) {
  CalendarModule.createEvent('a', 'b');
}
"#,
        ),
    ]);
    // The ObjC module is `RCTCalendarModule` with the prefix dropped.
    assert!(
        linked(
            &e,
            "onPress",
            "RCTCalendarModule::createEvent",
            "react-native"
        ),
        "{e:#?}"
    );
    assert!(
        linked(
            &e,
            "onPress",
            "com.x.CalendarModule.createEvent",
            "react-native"
        ),
        "{e:#?}"
    );
    // `RCT_REMAP_METHOD(find, findWithResolver:…)` is `find` to JavaScript.
    assert!(
        linked(
            &e,
            "lookup",
            "RCTCalendarModule::findWithResolver",
            "react-native"
        ),
        "{e:#?}"
    );
    assert!(
        linked(&e, "toast", "com.x.ToastModule.show", "react-native"),
        "{e:#?}"
    );
    assert!(
        linked(&e, "toast", "Counter.increment", "react-native"),
        "{e:#?}"
    );
    assert!(
        !e.iter().any(|(s, _, v, _)| v == "react-native"
            && (s.ends_with("nothing") || s.ends_with("unrelated"))),
        "{e:#?}"
    );
    assert_eq!(channel_count(&e, "react-native"), 5, "{e:#?}");
    // `@ReactMethod` and the Swift extern methods are entries now.
    assert!(
        entries
            .iter()
            .any(|n| n.ends_with("react-native::com.x.CalendarModule.createEvent")),
        "{entries:#?}"
    );
    assert!(
        entries
            .iter()
            .any(|n| n.contains("react-native::") && n.contains("Counter")),
        "{entries:#?}"
    );
    assert!(
        !entries.iter().any(|n| n.ends_with("notExported")),
        "{entries:#?}"
    );
}

#[test]
fn react_native_turbo_module_spec_reaches_the_native_module() {
    let (e, _) = run(&[
        ("android/CalendarModule.kt", RN_KOTLIN),
        (
            "src/NativeCalendar.ts",
            r#"import type { TurboModule } from 'react-native';
import { TurboModuleRegistry } from 'react-native';

export interface Spec extends TurboModule {
  createEvent(name: string, location: string): void;
  unknownMethod(): void;
}

export default TurboModuleRegistry.getEnforcing<Spec>('CalendarModule');
"#,
        ),
    ]);
    assert!(
        linked(
            &e,
            "Spec.createEvent",
            "com.x.CalendarModule.createEvent",
            "react-native"
        ),
        "{e:#?}"
    );
    assert_eq!(channel_count(&e, "react-native"), 1, "{e:#?}");
}

const DART_BATTERY: &str = r#"import 'package:flutter/services.dart';

class Battery {
  static const MethodChannel _channel = MethodChannel('samples/battery');
  static const MethodChannel _other = MethodChannel('samples/other');

  Future<int?> level() async {
    return _channel.invokeMethod<int>('getBatteryLevel');
  }

  Future<void> elsewhere() async {
    await _other.invokeMethod('getBatteryLevel');
  }

  void listen() {
    _channel.setMethodCallHandler(_onCall);
  }

  Future<dynamic> _onCall(MethodCall call) async {
    switch (call.method) {
      case 'charging':
        return true;
    }
  }
}
"#;

#[test]
fn flutter_method_channels_link_both_directions_across_platforms() {
    let (e, entries) = run(&[
        ("lib/battery.dart", DART_BATTERY),
        (
            "android/MainActivity.kt",
            r#"package com.example

import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    private val CHANNEL = "samples/battery"

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        val channel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, CHANNEL)
        channel.setMethodCallHandler { call, result ->
            when (call.method) {
                "getBatteryLevel" -> result.success(1)
                else -> result.notImplemented()
            }
        }
        channel.invokeMethod("charging", null)
    }
}
"#,
        ),
        (
            "android/Legacy.java",
            r#"package com.example;

import io.flutter.plugin.common.MethodCall;
import io.flutter.plugin.common.MethodChannel;

public class Legacy implements MethodChannel.MethodCallHandler {
    static void register(io.flutter.plugin.common.BinaryMessenger m) {
        new MethodChannel(m, "samples/battery").setMethodCallHandler(new Legacy());
    }

    @Override
    public void onMethodCall(MethodCall call, MethodChannel.Result result) {
        if (call.method.equals("getBatteryLevel")) {
            result.success(2);
        }
    }
}
"#,
        ),
        (
            "ios/AppDelegate.swift",
            r#"import Flutter
import UIKit

class AppDelegate: FlutterAppDelegate {
  func wire(controller: FlutterViewController) {
    let channel = FlutterMethodChannel(name: "samples/battery", binaryMessenger: controller.binaryMessenger)
    channel.setMethodCallHandler({ (call: FlutterMethodCall, result: @escaping FlutterResult) -> Void in
      switch call.method {
      case "getBatteryLevel":
        result(3)
      default:
        result(FlutterMethodNotImplemented)
      }
    })
  }
}
"#,
        ),
        (
            "macos/Plugin.m",
            r#"#import <FlutterMacOS/FlutterMacOS.h>

@implementation BatteryPlugin
- (void)wire:(id)registrar {
  FlutterMethodChannel* channel = [FlutterMethodChannel methodChannelWithName:@"samples/battery" binaryMessenger:[registrar messenger]];
  [channel setMethodCallHandler:^(FlutterMethodCall* call, FlutterResult result) {
    if ([@"getBatteryLevel" isEqualToString:call.method]) {
      result(@4);
    }
  }];
}
@end
"#,
        ),
    ]);
    let via = "flutter-method-channel";
    for handler in [
        "com.example.MainActivity.configureFlutterEngine",
        "com.example.Legacy.onMethodCall",
        "AppDelegate.wire",
        "BatteryPlugin::wire",
    ] {
        assert!(
            linked(&e, "Battery::level", handler, via),
            "{handler} {e:#?}"
        );
    }
    // Native → Dart: the platform's `invokeMethod("charging")`.
    assert!(
        linked(
            &e,
            "com.example.MainActivity.configureFlutterEngine",
            "Battery::_onCall",
            via
        ),
        "{e:#?}"
    );
    // Another channel's method of the same name reaches nothing.
    assert!(
        !e.iter()
            .any(|(s, _, v, _)| v == via && s.ends_with("elsewhere")),
        "{e:#?}"
    );
    assert_eq!(channel_count(&e, via), 5, "{e:#?}");
    assert!(
        entries
            .iter()
            .any(|n| n
                .ends_with("flutter-method-channel::samples/battery#getBatteryLevel")),
        "{entries:#?}"
    );
}

#[test]
fn flutter_channel_built_at_run_time_matches_by_method_only_when_no_exact_key() {
    let (e, _) = run(&[
        (
            "lib/plugin.dart",
            r#"import 'package:flutter/services.dart';

class Plugin {
  final MethodChannel channel;
  Plugin(String name) : channel = MethodChannel('plugins/' + name);

  Future<String?> version() => channel.invokeMethod<String>('getPlatformVersion');
}
"#,
        ),
        (
            "android/PluginImpl.kt",
            r#"package p

import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

class PluginImpl : MethodChannel.MethodCallHandler {
    fun attach(m: io.flutter.plugin.common.BinaryMessenger) {
        MethodChannel(m, "plugins/demo").setMethodCallHandler(this)
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        if (call.method == "getPlatformVersion") {
            result.success("1")
        }
    }
}
"#,
        ),
    ]);
    assert!(
        linked(
            &e,
            "Plugin::version",
            "p.PluginImpl.onMethodCall",
            "flutter-method-channel"
        ),
        "{e:#?}"
    );
}
