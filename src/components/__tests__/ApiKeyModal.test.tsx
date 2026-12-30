import { render, screen, fireEvent } from "@testing-library/react";
import { describe, it, expect, vi } from "vitest";
import { ApiKeyModal } from "../ApiKeyModal";

describe("ApiKeyModal", () => {
  const defaultProps = {
    isOpen: true,
    onClose: vi.fn(),
    onSubmit: vi.fn(),
    providerName: "gemini",
    isLoading: false,
  };

  it("renders when open", () => {
    render(<ApiKeyModal {...defaultProps} />);

    expect(screen.getByText("Add Gemini API Key")).toBeInTheDocument();
    expect(screen.getByText(/Enter your API key to enable Gemini/)).toBeInTheDocument();
  });

  it("does not render when closed", () => {
    render(<ApiKeyModal {...defaultProps} isOpen={false} />);

    expect(screen.queryByText("Add Gemini API Key")).not.toBeInTheDocument();
  });

  it("shows provider-specific link for Gemini", () => {
    render(<ApiKeyModal {...defaultProps} />);

    const link = screen.getByText("Get your Gemini API key");
    expect(link).toBeInTheDocument();
    expect(link.closest("a")).toHaveAttribute("href", "https://aistudio.google.com/apikey");
  });


  it("shows provider-specific link for Meta Muse", () => {
    render(<ApiKeyModal {...defaultProps} providerName="muse" />);

    expect(screen.getByText("Add Meta Muse API Key")).toBeInTheDocument();
    expect(screen.getByPlaceholderText("Enter your Meta Muse API key")).toBeInTheDocument();
    const link = screen.getByText("Get your Meta Muse API key");
    expect(link.closest("a")).toHaveAttribute(
      "href",
      "https://dev.meta.ai/docs/api-reference/voice/realtime",
    );
  });

  it("shows provider-specific link for AssemblyAI", () => {
    render(<ApiKeyModal {...defaultProps} providerName="assemblyai" />);

    expect(screen.getByText("Add AssemblyAI API Key")).toBeInTheDocument();
    expect(screen.getByPlaceholderText("Enter your AssemblyAI API key")).toBeInTheDocument();
    const link = screen.getByText("Get your AssemblyAI API key");
    expect(link.closest("a")).toHaveAttribute("href", "https://app.assemblyai.com");
  });

  it("shows provider-specific link for Anthropic", () => {
    render(<ApiKeyModal {...defaultProps} providerName="anthropic" />);

    expect(screen.getByText("Add Anthropic API Key")).toBeInTheDocument();
    const link = screen.getByText("Get your Anthropic API key");
    expect(link).toBeInTheDocument();
    expect(link.closest("a")).toHaveAttribute(
      "href",
      "https://console.anthropic.com/settings/keys",
    );
  });

  it("calls onSubmit with API key", async () => {
    const onSubmit = vi.fn();
    render(<ApiKeyModal {...defaultProps} onSubmit={onSubmit} />);

    const input = screen.getByPlaceholderText("Enter your Gemini API key");
    fireEvent.change(input, { target: { value: "test-api-key-12345" } });

    const form = input.closest("form");
    if (form) {
      fireEvent.submit(form);
    }

    expect(onSubmit).toHaveBeenCalledWith("test-api-key-12345");
  });

  it("does not submit empty API key", () => {
    const onSubmit = vi.fn();
    render(<ApiKeyModal {...defaultProps} onSubmit={onSubmit} />);

    const form = screen.getByPlaceholderText("Enter your Gemini API key").closest("form");
    if (form) {
      fireEvent.submit(form);
    }

    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("disables submit button for empty input", () => {
    render(<ApiKeyModal {...defaultProps} />);

    const submitButton = screen.getByText("Save API Key");
    expect(submitButton).toBeDisabled();
  });

  it("enables submit button when input has value", () => {
    render(<ApiKeyModal {...defaultProps} />);

    const input = screen.getByPlaceholderText("Enter your Gemini API key");
    fireEvent.change(input, { target: { value: "test-key" } });

    const submitButton = screen.getByText("Save API Key");
    expect(submitButton).toBeEnabled();
  });

  it("shows loading state", () => {
    render(<ApiKeyModal {...defaultProps} isLoading={true} />);

    expect(screen.getByText("Saving...")).toBeInTheDocument();

    const submitButton = screen.getByText("Saving...").closest("button");
    expect(submitButton).toBeDisabled();

    const input = screen.getByPlaceholderText("Enter your Gemini API key");
    expect(input).toBeDisabled();
  });

  it("calls onClose when cancel is clicked", () => {
    const onClose = vi.fn();
    render(<ApiKeyModal {...defaultProps} onClose={onClose} />);

    const cancelButton = screen.getByText("Cancel");
    fireEvent.click(cancelButton);

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("clears input when closing", () => {
    const { rerender } = render(<ApiKeyModal {...defaultProps} />);

    const input = screen.getByPlaceholderText("Enter your Gemini API key");
    fireEvent.change(input, { target: { value: "test-key" } });

    expect(input).toHaveValue("test-key");

    // Close modal
    rerender(<ApiKeyModal {...defaultProps} isOpen={false} />);

    // Reopen modal
    rerender(<ApiKeyModal {...defaultProps} isOpen={true} />);

    const newInput = screen.getByPlaceholderText("Enter your Gemini API key");
    expect(newInput).toHaveValue("");
  });

  it("prevents form submission when loading", () => {
    const onSubmit = vi.fn();
    render(<ApiKeyModal {...defaultProps} onSubmit={onSubmit} isLoading={true} />);

    const input = screen.getByPlaceholderText("Enter your Gemini API key");
    fireEvent.change(input, { target: { value: "test-key" } });

    const form = input.closest("form");
    if (form) {
      fireEvent.submit(form);
    }

    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("shows why a key was refused under the field, keeping it and its focus", async () => {
    const onSubmit = vi.fn().mockRejectedValue(new Error("Invalid key"));
    render(<ApiKeyModal {...defaultProps} onSubmit={onSubmit} />);
    const input = screen.getByLabelText("API Key");
    fireEvent.change(input, { target: { value: "wrong" } });
    fireEvent.submit(input.closest("form")!);

    expect(await screen.findByRole("alert")).toHaveTextContent("Invalid key");
    expect(input).toHaveValue("wrong");
    expect(input).toHaveFocus();
    expect(input).toHaveAccessibleDescription("Invalid key");

    fireEvent.change(input, { target: { value: "right" } });
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("ignores Escape while a key is being saved", () => {
    const onClose = vi.fn();
    const { rerender } = render(<ApiKeyModal {...defaultProps} onClose={onClose} />);
    const input = screen.getByLabelText("API Key");
    fireEvent.change(input, { target: { value: "typed" } });
    rerender(<ApiKeyModal {...defaultProps} onClose={onClose} isLoading />);

    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();
    expect(input).toHaveValue("typed");
  });
});
