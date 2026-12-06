// Multipass-styled ThemeData for PBT Studio.
// Copy-pasted and adapted from src/client/gui/lib/main.dart (lines 308-377) and
// src/client/gui/lib/colors.dart so production multipass.gui stays untouched.
import 'package:flutter/material.dart';

class MultipassColors {
  static const Color sidebarBg = Color(0xff262626);
  static const Color sidebarSelectedBg = Color(0xff3d3d3d);
  static const Color primaryGreen = Color(0xff0E8620);
  static const Color warningAmber = Color(0xffCC7900);
  static const Color infoBlue = Color(0xff0066CC);
  static const Color dangerRed = Color(0xffC7162B);
  static const Color borderSubtle = Color(0xffD9D9D9);
  static const Color borderDark = Color(0xff333333);
  static const Color surfaceSubtle = Color(0xffF2F2F2);
  static const Color textSecondary = Color(0xff555555);
}

final ThemeData multipassStudioTheme = ThemeData(
  useMaterial3: false,
  fontFamily: 'Ubuntu',
  scaffoldBackgroundColor: Colors.white,
  dividerColor: MultipassColors.borderSubtle,
  inputDecorationTheme: const InputDecorationTheme(
    contentPadding: EdgeInsets.symmetric(vertical: 12, horizontal: 8),
    fillColor: MultipassColors.surfaceSubtle,
    filled: true,
    focusedBorder: UnderlineInputBorder(
      borderSide: BorderSide(width: 2, color: Colors.black),
      borderRadius: BorderRadius.zero,
    ),
    enabledBorder: UnderlineInputBorder(
      borderSide: BorderSide(width: 2, color: Colors.black),
      borderRadius: BorderRadius.zero,
    ),
    isDense: true,
    suffixIconColor: Colors.black,
  ),
  outlinedButtonTheme: OutlinedButtonThemeData(
    style: OutlinedButton.styleFrom(
      disabledForegroundColor: Colors.black.withAlpha(128),
      foregroundColor: Colors.black,
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(2)),
      side: const BorderSide(color: MultipassColors.borderDark),
      textStyle: const TextStyle(fontFamily: 'Ubuntu', fontSize: 14),
    ),
  ),
  textButtonTheme: TextButtonThemeData(
    style: TextButton.styleFrom(
      backgroundColor: MultipassColors.primaryGreen,
      disabledBackgroundColor: MultipassColors.primaryGreen.withAlpha(110),
      disabledForegroundColor: Colors.white.withAlpha(190),
      foregroundColor: Colors.white,
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(2)),
      textStyle: const TextStyle(fontFamily: 'Ubuntu', fontSize: 14),
    ),
  ),
  tabBarTheme: const TabBarThemeData(
    indicator: BoxDecoration(
      color: Colors.black12,
      border: Border(bottom: BorderSide(width: 3, color: Colors.black)),
    ),
    indicatorSize: TabBarIndicatorSize.tab,
    labelColor: Colors.black,
    labelStyle: TextStyle(fontFamily: 'Ubuntu', fontWeight: FontWeight.bold),
    unselectedLabelColor: Colors.black87,
    unselectedLabelStyle: TextStyle(
      fontFamily: 'Ubuntu',
      fontWeight: FontWeight.bold,
    ),
    tabAlignment: TabAlignment.start,
  ),
);

Widget statusBadge(String text, Color color) {
  return Container(
    padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
    decoration: BoxDecoration(
      color: color.withAlpha(24),
      border: Border.all(color: color),
      borderRadius: BorderRadius.circular(2),
    ),
    child: Text(
      text,
      style: TextStyle(
        color: color,
        fontSize: 11.5,
        fontWeight: FontWeight.bold,
      ),
    ),
  );
}
