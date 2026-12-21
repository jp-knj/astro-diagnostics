import { useState as state } from "react";
export type Hidden = string;
export function Toggle() {
  const [value, setValue] = state(false);
  return <button onClick={() => setValue(!value)}>{window.name}</button>;
}
export const Label = ({window}) => <span>{window}</span>;
