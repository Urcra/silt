import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import type { AgentSetting } from "../api";
import { AgentSettings } from "./AgentSettings";

afterEach(cleanup);

const setting = (
  id: string,
  name: string,
  category: string | null,
  current: string,
  choices: [string, string][],
) =>
  ({
    id,
    name,
    category,
    current,
    choices: choices.map(([id, name]) => ({ id, name, description: null })),
  }) as AgentSetting;

// As Copilot offers them.
const copilot = [
  setting("model", "Model", "model", "claude-opus-5.5", [
    ["claude-opus-5.5", "Claude Opus 5.5"],
    ["gpt-6.2-sol", "GPT-6.2 Sol"],
  ]),
  setting("reasoning_effort", "Reasoning Effort", "thought_level", "high", [
    ["low", "low"],
    ["high", "high"],
  ]),
  setting("contextTier", "Context Size", null, "default", [
    ["default", "200K"],
    ["long_context", "1M"],
  ]),
];

test("the panel offers the agent's context sizes, and the chip names only the model and effort", () => {
  const onSetting = vi.fn();
  render(
    <AgentSettings
      settings={copilot}
      value={(each) =>
        each.id === "contextTier" ? "long_context" : each.current
      }
      onSetting={onSetting}
    />,
  );
  const chip = screen.getByRole("button", {
    name: "model and effort: Claude Opus 5.5 · high effort",
  });
  fireEvent.click(chip);
  const context = screen.getByRole("radiogroup", { name: "context" });
  expect(screen.getByRole("radio", { name: "1M" })).toHaveAttribute(
    "aria-checked",
    "true",
  );
  fireEvent.click(screen.getByRole("radio", { name: "200K" }));
  expect(onSetting).toHaveBeenCalledWith("contextTier", "default");
  expect(context).toBeInTheDocument();
});

test("an agent without a context setting shows no context row", () => {
  render(<AgentSettings settings={copilot.slice(0, 2)} onSetting={() => {}} />);
  fireEvent.click(screen.getByRole("button", { name: /^model and effort/ }));
  expect(screen.queryByRole("radiogroup", { name: "context" })).toBeNull();
});
