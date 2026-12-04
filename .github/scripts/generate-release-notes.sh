#!/usr/bin/env bash
set -euo pipefail

TAG="${TAG:?TAG is required (e.g. v0.3.0)}"
REPO="${REPO:?REPO is required (e.g. owner/repo)}"
OUT_FILE="${OUT_FILE:-release-notes.md}"
REQUIRE_AI="${REQUIRE_AI:-false}"

write_output() {
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    echo "$1=$2" >> "$GITHUB_OUTPUT"
  fi
}

TARGET_REF="$(git rev-parse --verify "${TAG}^{commit}" 2>/dev/null || git rev-parse HEAD)"
PREV_TAG="$(git describe --tags --abbrev=0 --match 'v*' "${TARGET_REF}^" 2>/dev/null || true)"

if [ -n "$PREV_TAG" ]; then
  COMMITS="$(git log "${PREV_TAG}..${TARGET_REF}" --no-merges -n 60 --pretty=format:'- %s')"
else
  COMMITS="$(git log "${TARGET_REF}" -n 40 --no-merges --pretty=format:'- %s')"
fi

if [ -z "$COMMITS" ]; then
  echo "::notice::No commits found for release notes."
  write_output "has_notes" "false"
  write_output "ai_generated" "false"
  write_output "body_path" ""
  exit 0
fi

# Cap prompt size defensively for free-tier token limits.
COMMITS_PROMPT="$(printf '%s' "$COMMITS" | head -c 8000)"

SUMMARY=""
AI_GENERATED="false"

if [ -n "${GEMINI_API_KEY:-}" ]; then
  PAYLOAD="$(jq -n \
    --arg tag "$TAG" \
    --arg commits "$COMMITS_PROMPT" \
    '{
      system_instruction: {
        parts: [
          {
            text: "You write short, clear, player-facing release notes for Foundations Map (an X4: Foundations 2D/3D universe & savegame map viewer). Output 3-8 concise Markdown bullet points summarizing user-visible features, performance improvements, and fixes. Skip internal CI/formatting/test/version-bump chatter unless user-facing. Do not include a top-level title or version heading. Keep it under 150 words."
          }
        ]
      },
      contents: [
        {
          role: "user",
          parts: [
            {
              text: ("Summarize these commits for release " + $tag + ":\n\n" + $commits)
            }
          ]
        }
      ],
      generationConfig: {
        temperature: 0.3,
        maxOutputTokens: 2048
      }
    }')"

  if [ -n "${GEMINI_MODEL:-}" ]; then
    MODELS=("$GEMINI_MODEL")
  else
    MODELS=(
      "gemini-3.5-flash-lite"
      "gemini-flash-latest"
      "gemini-3.8-flash"
      "gemini-2.5-flash"
    )
  fi

  TMP_RESP="$(mktemp)"
  trap 'rm -f "$TMP_RESP"' EXIT

  for MODEL in "${MODELS[@]}"; do
    HTTP_CODE="$(curl --silent --show-error --max-time 30 \
      -o "$TMP_RESP" -w "%{http_code}" \
      -X POST "https://generativelanguage.googleapis.com/v1beta/models/${MODEL}:generateContent" \
      -H "Content-Type: application/json" \
      -H "X-goog-api-key: ${GEMINI_API_KEY}" \
      -d "$PAYLOAD" || true)"
    HTTP_CODE="${HTTP_CODE:-000}"

    if [ "$HTTP_CODE" = "200" ]; then
      SUMMARY="$(jq -r '[.candidates[0].content.parts[]? | select(.thought != true) | .text // empty] | join("") | gsub("^[ \t\r\n]+|[ \t\r\n]+$"; "")' "$TMP_RESP" 2>/dev/null || true)"
      if [ -n "$SUMMARY" ]; then
        echo "Generated AI release notes using Gemini model: ${MODEL}"
        AI_GENERATED="true"
        break
      fi
      echo "::warning::Gemini model ${MODEL} returned HTTP 200 with empty text."
    else
      ERR_MSG="$(jq -r '.error.message // empty' "$TMP_RESP" 2>/dev/null | head -c 240 || true)"
      echo "::warning::Gemini model ${MODEL} returned HTTP ${HTTP_CODE}${ERR_MSG:+: ${ERR_MSG}}"
    fi
  done
else
  echo "::notice::GEMINI_API_KEY secret is not set; skipping AI release notes generation."
fi

if [ -z "$SUMMARY" ]; then
  if [ "$REQUIRE_AI" = "true" ]; then
    echo "::error::Failed to generate AI release notes via Gemini."
    exit 1
  fi

  echo "::warning::Falling back to formatted commit list for release notes."
  FILTERED="$(printf '%s\n' "$COMMITS" | grep -Ev '^- (chore|ci|style|test)(\([^)]*\))?:' || true)"
  if [ -n "$FILTERED" ]; then
    SUMMARY="$FILTERED"
  else
    SUMMARY="$COMMITS"
  fi
fi

printf '%s\n' "$SUMMARY" > "$OUT_FILE"
if [ -n "$PREV_TAG" ]; then
  printf '\n**Full Changelog**: https://github.com/%s/compare/%s...%s\n' \
    "$REPO" "$PREV_TAG" "$TAG" >> "$OUT_FILE"
fi

write_output "has_notes" "true"
write_output "ai_generated" "$AI_GENERATED"
write_output "body_path" "$OUT_FILE"
