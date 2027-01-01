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
      (setq gossip-sessions--drawn nil)
      (gossip-sessions--draw)
      (should (equal (buffer-string) drawn)))
    ;; What is above it can still change.
    (ss-hear 'session/rows :id "s-1" :rows [(:key "k498" :who "claude" :ts 1.0 :text "Another end")])
    (should (string-search "Another end" (buffer-string)))
    (should (string-search "word word" (buffer-string)))))

;;; What attacks on it found

(defun ss-rows (&rest rows)
  "ROWS as the daemon sends them, each (KEY WHO TEXT [RESULT])."
  (vconcat (mapcar (pcase-lambda (`(,key ,who ,text ,result))
                     (append (list :key key :who who :text text :ts 1.0)
                             (when (equal who "tool") (list :tool "Bash" :input "in" :result (or result "")))))
                   rows)))

(defun ss-looks ()
  "What is in this buffer and how it looks."
  (list (buffer-string) (object-intervals (buffer-string))))

(defun ss-letters (text)
  "How each letter of TEXT looks, in whatever order that is kept."
  (cl-loop for i below (length text)
           ;; In Emacs 28 what a click does remembers where it was made.
           collect (sort (cl-loop for (k v) on (text-properties-at i text) by #'cddr unless (eq k 'action) collect (cons k v)) (lambda (a b) (string< (car a) (car b))))))

(defun ss-line () (buffer-substring-no-properties (line-beginning-position) (line-end-position)))

(ert-deftest ss-open-on-the-page-it-is-live-wherever-one-is ()
  (st-with 120
    (st-to "physics") (ut-type "TAB") (ss-answer)
    (setq ut-asked nil)
    (with-temp-buffer (ss-hear 'session/rows :id "s-1" :write " more"))
    (should-not (ut-take 'session/watch))
    (ss-sees "Two of them more")
    ;; And when another is opened and closed again.
    (st-to "books") (ut-type "RET")
    (funcall (nth 2 (ut-take 'session/watch)) '(:id "s-3" :rows [] :writing ""))
    (kill-buffer (current-buffer))
    (should (equal (mapcar (lambda (a) (plist-get (nth 1 a) :id)) ut-asked) '("s-3")))))

(ert-deftest ss-what-one-reads-stays-whatever-comes-above-it ()
  (ss-with 80
    (let ((text (mapconcat (lambda (i) (format "line %d." i)) (number-sequence 1 40) "\n")))
      (ss-hear 'session/rows :id "s-1" :fresh t :rows (ss-rows '("1" "you" "Go on")) :write text)
      (goto-char (point-min)) (search-forward "line 16.")
      (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("2" "you" "And the docs")))
      (should (equal (ss-line) "line 16."))
      ;; It is all there now, and is a row.
      (ss-hear 'session/rows :id "s-1" :rows (ss-rows (list "3" "claude" (concat text "\nend"))) :written t)
      (should (equal (ss-line) "line 16."))
      ;; Where somebody begins to speak.
      (goto-char (point-min)) (search-forward "line 1.") (forward-line -1)
      (should (string-prefix-p "physics" (ss-line)))
      (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("1" "you" "Go on\nand on")))
      (should (string-prefix-p "physics" (ss-line)))
      (forward-line 1) (should (equal (ss-line) "line 1.")))
    ;; In a question.
    (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/x" :state "asks" :ts 1.0 :ask '(:tool "Bash" :text "Remove it" :input "rm a\nrm b\nrm c"))
    (goto-char (point-min)) (search-forward "rm b")
    (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("4" "note" "one more")))
    (should (equal (ss-line) "    rm b"))))

(ert-deftest ss-a-tool-further-up-has-its-result-late ()
  (ss-with 80
    (ss-hear 'session/rows :id "s-1" :fresh t :rows (ss-rows '("1" "tool" "one") '("2" "tool" "two") '("3" "tool" "three" "x\ny")))
    (ut-type "<backtab>")
    (goto-char (point-min)) (search-forward "Bash: three")
    (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("1" "tool" "one" "a\nb\nc")))
    (should (equal (ss-line) "  Bash: three"))
    ;; Closed, it is in the line that is left.
    (ut-type "<backtab>")
    (should (equal (ss-line) "▸ 3 tool calls"))))

(ert-deftest ss-opened-tools-stay-open ()
  (ss-with 80
    (let ((many (cl-loop for i below 450 collect (list (format "k%d" i) "tool" (format "t%d" i)))))
      (ss-hear 'session/rows :id "s-1" :fresh t :rows (apply #'ss-rows many))
      (goto-char (point-min)) (search-forward "tool calls") (ut-type "TAB")
      (ss-sees "▾")
      (dotimes (i 120) (ss-hear 'session/rows :id "s-1" :rows (ss-rows (list (format "n%d" i) "tool" "x"))))
      (ss-sees "▾") (ss-misses "▸")
      (goto-char (point-min)) (search-forward "▾") (ut-type "TAB")
      (ss-misses "▾"))
    ;; All of them: those that come later too, but for what was closed by hand.
    (ut-type "<backtab>")
    (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("a" "claude" "Now") '("b" "tool" "later")))
    (ss-misses "▸")
    (goto-char (point-min)) (search-forward "▾ Bash: later") (ut-type "TAB")
    (ss-sees "▸ Bash: later") (ss-sees "▾")))

(ert-deftest ss-only-what-is-new-is-drawn ()
  (ss-with 80
    (let* ((drawn nil)
           (watch (lambda (b) (push (car b) drawn)))
           (news (lambda (&rest params) (setq drawn nil) (apply #'ss-hear 'session/rows :id "s-1" params) (nreverse drawn))))
      (ss-hear 'session/rows :id "s-1" :fresh t :rows (ss-rows '("1" "you" "Go on") '("2" "claude" "I do") '("3" "tool" "x")))
      (advice-add 'gossip-sessions--insert-block :before watch)
      (unwind-protect
          (progn
            (should (equal (funcall news :rows (ss-rows '("4" "claude" "Done"))) '("4")))
            ;; What came out of a closed tool is not seen.
            (should-not (funcall news :rows (ss-rows '("3" "tool" "x" "result"))))
            (should (equal (funcall news :rows (ss-rows '("2" "claude" "I do it"))) '("2" "3" "4")))
            (let ((long (mapconcat (lambda (i) (format "Line %d of a long reply." i)) (number-sequence 1 1000) "\n")))
              (should (> (length (funcall news :write long)) 5))
              (should (equal (funcall news :write " And") '(writing)))))
        (advice-remove 'gossip-sessions--insert-block watch)))))

(ert-deftest ss-pieces-of-a-reply-look-like-all-of-it ()
  (random "gossip")
  (let ((lines ["```" "```sh" "  ```" "````" "- one **two**" "" "# Head" "plain `code` and https://a.example/x" "**open" "1. first" "    deep" "| a | b |"]))
    (dotimes (_ 300)
      (let* ((text (mapconcat (lambda (_) (aref lines (random (length lines)))) (number-sequence 1 (1+ (random 40))) "\n"))
             (gossip-sessions--piece (1+ (random 60)))
             (pieces (gossip-sessions--pieces text)))
        (should (equal (string-join pieces) text))
        (let ((all (gossip-rich text)) (parts (mapconcat #'gossip-rich pieces "")))
          (should (equal parts all))
          (should (equal (ss-letters parts) (ss-letters all))))))))

(ert-deftest ss-drawn-in-parts-it-looks-like-drawn-at-once ()
  (random "again")
  (ss-with 60
    (let ((n 0) (say (lambda () (aref ["a" "b **c**\nd" "```\nx" "x\n```\ny" "" "- e"] (random 6)))))
      (dotimes (_ 250)
        (pcase (random 9)
          ((or 0 1) (ss-hear 'session/rows :id "s-1" :write (funcall say)))
          ((or 2 3 4)
           (let ((key (if (and (> n 3) (= 0 (random 3))) (- n (random 3)) (setq n (1+ n)))))
             (ss-hear 'session/rows :id "s-1" :written (if (= 0 (random 2)) t :json-false)
                      :rows (ss-rows (list (number-to-string key) (aref ["you" "claude" "tool" "tool" "note"] (random 5)) (funcall say) (funcall say))))))
          (5 (ss-hear 'session/changed :id "s-1" :name (aref ["physics" "chemistry"] (random 2)) :folder "/x" :state "working" :ts 1.0
                      :ask (when (= 0 (random 2)) '(:tool "Bash" :text "Remove it" :input "rm"))))
          (6 (ut-type "<backtab>"))
          (7 (goto-char (random (point-max))) (ut-type "TAB"))
          (8 (when (= 0 (random 5)) (ss-hear 'session/rows :id "s-1" :fresh t :rows []))))
        (let ((now (ss-looks)))
          (setq gossip-sessions--drawn nil)
          (gossip-sessions--draw)
          (should (equal (car now) (car (ss-looks))))
          (should (gossip-ui--same-p (car now) (buffer-string))))))))

(ert-deftest ss-g-asks-for-everything-again ()
  (st-with 100
    (st-to "physics") (ut-type "RET")
    (funcall (nth 3 (ut-take 'session/watch)) '(:code -1 :message "that session is gone"))
    (setq ut-asked nil)
    (cl-letf (((symbol-function 'gossip-ensure) #'ignore)) (ut-type "g"))
    (funcall (nth 2 (ut-take 'session/list)) (plist-get (st-state) :session/list))
    (ss-answer)
    (ss-sees "Two of them")
    (kill-buffer (current-buffer))))

(ert-deftest ss-what-is-copied-is-text ()
  (ss-with 100
    (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("20" "claude" "- one **two**")))
    (goto-char (point-min)) (search-forward "one")
    (should-not (object-intervals (filter-buffer-substring (line-beginning-position) (line-end-position))))))

(ert-deftest ss-the-buffer-is-called-what-the-session-is ()
  (ss-with 100
    (ss-hear 'session/changed :id "s-1" :name "chemistry" :folder "/x" :state "working" :ts 1.0)
    (should (equal (buffer-name) "*gossip session: chemistry*"))))

(ert-deftest ss-seen-in-another-window-it-is-what-there-is-now ()
  (ss-with 80
    (let ((buffer (current-buffer)))
      (st-back)
      (ss-hear 'session/rows :id "s-1" :write " unseen")
      (let ((window (split-window)))
        (set-window-buffer window buffer)
        ;; Emacs 28 calls it with the page current.
        (gossip-sessions--shown window)
        (with-current-buffer buffer (ss-sees "unseen"))))))

(ert-deftest ss-a-question-is-answered-where-it-is-asked ()
  (dolist (key '("a" "d"))
    (st-with 120
      (st-to "site asks")
      (should (string-search "terminal it runs in" (cadr (should-error (ut-type key) :type 'user-error)))))))

(ert-deftest ss-three-hundred-are-listed-at-once ()
  (st-with 100
    (let ((all (vconcat (cl-loop for i below 300 collect (list :id (format "x-%d" i) :name (format "session %d" (% (* i 7919) 300)) :folder "/x" :state "working" :last "x" :ts 1.0))))
          (sorts 0))
      (cl-letf* ((sorted (symbol-function 'gossip-sessions--sort))
                 ((symbol-function 'gossip-sessions--sort) (lambda () (setq sorts (1+ sorts)) (funcall sorted))))
        (gossip-sessions--set all)
        (should (= sorts 1)))
      (should (equal (seq-take (mapcar (lambda (s) (plist-get s :name)) gossip-sessions--all) 3) '("session 0" "session 1" "session 10"))))))

;; Found with a real session, when nothing else complained.
(ert-deftest ss-nobody-says-it-is-unknown ()
  (ss-with 80
    (let (said)
      (cl-letf (((symbol-function 'message) (lambda (f &rest args) (when f (push (apply #'format f args) said)) nil)))
        (gossip--dispatch-notification nil 'session/changed '(:id "s-1" :name "physics" :folder "/x" :state "working" :last "" :ts 5.0))
        (gossip--dispatch-notification nil 'session/rows '(:id "s-1" :write " live"))
        (ss-draw) (ss-sees "live")
        (gossip--dispatch-notification nil 'session/gone '(:id "s-1")))
      (should-not said))))

(provide 'session-test)
