/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
export function contrastOnLayers(foreground: string, backgrounds: readonly string[]): {
  foreground: number[];
  background: number[];
  ratio: number;
};
export function measureOfficeScene(contrast: typeof contrastOnLayers): unknown;
export const officeMeasurementExpression: string;
