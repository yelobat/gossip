;;; session-test.el --- the sessions of Claude Code, against a stand-in daemon  -*- lexical-binding: t -*-
;; emacs -Q --batch -L . -L tests -l tests/session-test.el --eval '(ert-run-tests-batch-and-exit "^ss-")'

(require 'status-test)
(require 'subr-x)

(defun ss-answer ()
  "Answer with what is in the session, as the daemon does to whoever opens it."
  (let ((asked (ut-take 'session/watch)))
    (should (equal (nth 1 asked) '(:id "s-1" :on t)))
    (funcall (nth 2 asked)
             (with-temp-buffer
               (insert-file-contents (expand-file-name "session.json" st-dir))
               (st-times (json-parse-buffer :object-type 'plist :false-object :json-false :null-object nil))))
    (ss-draw)))

(defun ss-draw () (gossip-sessions--draw-all) (gossip-status--draw))

(defun ss-hear (method &rest params)
  (run-hook-with-args-until-success 'gossip-notification-functions method params)
  (ss-draw))

(defmacro ss-with (width &rest body)
  "Run BODY in the view of a session."
  (declare (indent 1))
  `(st-with ,width
     (st-to "physics") (ut-type "RET")
     (should (string-search "Loading" (ut-text)))
     (ss-answer)
     (unwind-protect (progn ,@body)
       (maphash (lambda (_ b) (when (buffer-live-p b) (kill-buffer b))) (copy-hash-table gossip-sessions--buffers)))))

(defun ss-sees (what)
  (unless (string-search what (ut-text)) (ert-fail (format "no %S in:\n%s" what (ut-text)))))
(defun ss-misses (what)
  (when (string-search what (ut-text)) (ert-fail (format "%S in:\n%s" what (ut-text)))))

(ert-deftest ss-a-session-opens-on-the-page ()
  (st-with 120
    (st-to "physics") (ut-type "TAB") (ss-answer)
    (st-to "site") (ut-type "TAB")
    (st-is "sessions-open")
    (ss-hear 'session/rows :id "s-1" :rows [(:key "8" :who "tool" :tool "Bash" :text "Run the tests" :failed t :ts 1.0)] :written t)
    (ss-hear 'session/rows :id "s-1" :write "Now all pass")
    (ss-sees "Now all pass") (ss-misses "Two of them")
    ;; Closed, nobody has to tell us.
    (st-to "physics")
    (ut-take 'session/watch)
    (ut-type "TAB")
    (should (equal (nth 1 (ut-take 'session/watch)) '(:id "s-1" :on :json-false)))))

(ert-deftest ss-what-it-asks-needs-you ()
  (st-with 120
    (st-to "site asks") (ut-type "TAB")
    (ss-sees "Needs you (4)") (ss-sees "rm -r cache") (ss-sees "Answer it in the terminal")
    (ss-hear 'session/changed :id "s-2" :name "site" :folder "/srv/docs" :state "working" :last "Bash: Remove the old build" :ts 5.0)
    (ss-sees "Needs you (3)")))

(ert-deftest ss-a-session-in-view ()
  (ss-with 100
    (should (string-match-p "physics.*working.*/srv/physics" (gossip-sessions--header)))
    (should (equal (split-string (ut-text) "\n" t)
                   '("you" "Hi" "physics" "Hello. What shall we do?"
                     "you  14:05" "Run the tests, then tidy up"
                     "physics  14:05" "I'll run **all** of them." "▸ 2 tool calls, 1 failed"
                     "── 14:06  the conversation was made shorter ──"
                     "physics  14:07" "▸ Bash: Run the tests" "Two of them")))
    ;; One of them, where the cursor is.
    (goto-char (point-min)) (search-forward "2 tool calls") (ut-type "TAB")
    (dolist (what '("▾ 2 tool calls, 1 failed" "  Bash: Build it" "    cargo build" "    error: no such file")) (ss-sees what))
    (ss-misses "cargo test --all")
    (should (string-prefix-p "▾" (st-line)))
    (ut-type "TAB")
    (ss-misses "cargo build")
    ;; All of them.
    (goto-char (point-max)) (ut-type "TAB")
    (ss-sees "cargo build") (ss-sees "cargo test --all")
    (let ((buffer (current-buffer)))
      (ut-type "q")
      (st-back)
      (kill-buffer buffer))
    (should (eq :json-false (plist-get (nth 1 (ut-take 'session/watch)) :on)))))

(ert-deftest ss-it-grows-and-stays-where-one-reads ()
  (ss-with 80
    (should (eobp))
    (ss-hear 'session/rows :id "s-1" :write " fail.")
    (ss-sees "Two of them fail.")
    (ss-hear 'session/rows :id "s-1" :rows [(:key "9" :who "claude" :text "Two of them fail. The rest is fine." :ts 1.0)] :written t)
    (ss-sees "The rest is fine.")
    (should (= 1 (how-many "Two of them fail" (point-min))))
    (should (eobp))
    (goto-char (point-min)) (search-forward "then tidy")
    (ss-hear 'session/rows :id "s-1" :write "and more")
    (ss-sees "and more")
    (should (looking-back "then tidy" (line-beginning-position)))
    ;; After /clear.
    (ss-hear 'session/rows :id "s-1" :fresh t :rows [])
    (ss-sees "Nothing was said here yet")
    (ss-misses "tidy")))

(ert-deftest ss-a-question-is-at-the-end ()
  (ss-with 80
    (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/srv/physics" :state "asks" :last "" :ts 5.0
             :ask '(:tool "Bash" :text "Remove it" :input "rm -r old"))
    (ss-sees "physics asks: Bash: Remove it") (ss-sees "rm -r old") (ss-sees "Answer it in the terminal")))

(ert-deftest ss-without-the-daemon-nobody-asks ()
  (ss-with 80
    (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/srv/physics" :state "asks" :last "" :ts 5.0
             :ask '(:tool "Bash" :text "Remove it" :input "rm -r old"))
    (gossip-ui--stopped)
    (ss-draw)
    (ss-misses "asks") (ss-sees "Two of them")
    (should-not (string-search "Remove it" (with-current-buffer "*gossip*" (buffer-string))))))

(ert-deftest ss-what-was-cut-has-no-count ()
  (ss-with 80
    (let ((long (mapconcat #'number-to-string (number-sequence 1 30) "\n")))
      (ss-hear 'session/rows :id "s-1" :fresh t :rows (vector (list :key "1" :who "tool" :tool "Bash" :text "a" :input "seq" :result long :ts 1.0)))
      (ut-type "TAB") (ss-sees "and 20 more lines")
      (ss-hear 'session/rows :id "s-1" :rows (vector (list :key "1" :who "tool" :tool "Bash" :text "a" :input "seq" :result (concat long "…") :ts 1.0)))
      (ss-sees "and more\n") (ss-misses "more lines"))))

(ert-deftest ss-what-has-no-time-shows-none ()
  (ss-with 80
    (ss-hear 'session/rows :id "s-1" :rows [(:key "20" :who "note" :text "stopped" :ts 0.0)])
    (ss-sees "── stopped ──")))

(ert-deftest ss-one-that-ended-can-still-be-read ()
  (ss-with 80
    (ss-hear 'session/gone :id "s-1")
    (ss-sees "Two of them")
    (should (string-search "ended" (gossip-sessions--header)))
    ;; The daemon starts again, and then it is there again.
    (setq ut-asked nil)
    (gossip-status--started)
    (should-not (ut-take 'session/watch))
    (funcall (nth 2 (ut-take 'session/list)) [(:id "s-1" :name "physics" :folder "/srv/physics" :state "idle" :last "Done." :ts 5.0)])
    (ss-answer)
    (should (string-search "idle" (gossip-sessions--header)))
    ;; An older one doesn't know of any.
    (gossip-status--started)
    (funcall (nth 3 (ut-take 'session/list)) '(:code -32601 :message "unknown method: session/list"))
    (should (string-search "ended" (gossip-sessions--header)))
    (st-back)
    (ss-misses "physics")
    (mapc #'kill-buffer (hash-table-values gossip-sessions--buffers))
    (should-not gossip-sessions--all)))

(ert-deftest ss-keys-act-on-its-agent ()
  (st-with 120
    (gossip-status--ask-groups)
    (funcall (nth 2 (ut-take 'group/list)) [])
    (ss-sees "Agents (1)")
    (st-to "physics")
    (should-error (ut-type "r") :type 'user-error)
    (st-to "books")
    (should (equal (gossip-status--somebody (gossip-status--chosen)) '("gsp1-me/claude")))
    (st-answers "physics" (ut-type "/"))
    (ss-sees "Sessions (1)")))

(ert-deftest ss-what-is-not-on-screen-is-drawn-once-it-is ()
  (ss-with 80
    (let ((buffer (current-buffer)))
      (st-back)
      (ss-hear 'session/rows :id "s-1" :write " unseen")
      (with-current-buffer buffer (should-not (string-search "unseen" (ut-text))))
      (switch-to-buffer buffer)
      (gossip-sessions--shown nil)
      (ss-sees "unseen"))))

(ert-deftest ss-a-long-session-is-drawn-at-once ()
  (ss-with 80
    (ss-hear 'session/rows :id "s-1" :fresh t
             :rows (vconcat (cl-loop for i below 500 collect
                                     (list :key (format "k%d" i) :who (if (zerop (% i 3)) "claude" "tool") :tool "Bash" :ts 1.0
                                           :text (if (zerop (% i 3)) (mapconcat (lambda (_) "Some **words** and `code`.") (make-list 40 nil) " ") "x")))))
    (should (= gossip-sessions--most (length (plist-get (gossip-sessions--with "s-1") :rows))))
    (let ((start (current-time)) ms)
      (dotimes (_ 10) (ss-hear 'session/rows :id "s-1" :write "word "))
      (setq ms (/ (car (time-convert (time-subtract nil start) 1000)) 10))
      (message "a piece of a reply at the end of a long session: %d ms" ms)
      (should (< ms 30)))
    ;; It is the same as if all had been drawn again.
    (let ((drawn (buffer-string)))
      (should (string-search (mapconcat #'identity (make-list 10 "word") " ") drawn))
      (setq gossip-sessions--above nil)
      (gossip-sessions--draw)
      (should (equal (buffer-string) drawn)))
    ;; What is above it can still change.
    (ss-hear 'session/rows :id "s-1" :rows [(:key "k498" :who "claude" :ts 1.0 :text "Another end")])
    (should (string-search "Another end" (buffer-string)))
    (should (string-search "word word" (buffer-string)))))

(provide 'session-test)
