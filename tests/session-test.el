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

(ert-deftest ss-a-session-in-two-windows ()
  (st-with 100
    (st-to "books") (ut-type "TAB")
    (ss-sees "2 windows  All 24")
    (ss-sees "Windows   This is the newest of 2. Close the others in their terminals")))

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
    (ss-sees "Needs you (4)") (ss-sees "rm -r cache") (ss-sees "a answers it, d refuses")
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
                     "physics  14:07" "▸ Bash: Run the tests" "Two of them"
                     "you  waiting" "Then look at the docs" "› ")))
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
    (ss-misses "tidy") (ss-misses "waiting")))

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
    (gossip-ui--stopped)
    (gossip-status--started)
    (funcall (nth 3 (ut-take 'session/list)) '(:code -32601 :message "unknown method: session/list"))
    (gossip-sessions--settle)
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
    (should (string-search "no agent of gossip runs in it" (cadr (should-error (gossip-status--somebody (gossip-status--chosen)) :type 'user-error))))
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

;;; Writing in it

(defmacro ss-live (&rest body)
  "Run BODY as if the daemon were there to be asked."
  `(cl-letf (((symbol-function 'gossip-ensure) #'ignore)) ,@body))

(defun ss-old (state)
  "The session as its plugin from before the update tells of it, in STATE."
  (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/srv/physics" :state state :last "" :ts 5.0))

(ert-deftest ss-writing-in-a-session ()
  (ss-with 80
    (ss-live
     ;; Anywhere in it, what is typed goes on the last line.
     (goto-char (point-min))
     (ut-type "A l s o SPC g q C-j i t RET")
     (let ((asked (ut-take 'session/send)))
       (should (equal (nth 1 asked) '(:id "s-1" :text "Also gq\nit")))
       (should (equal (gossip-ui--draft) ""))
       (ss-hear 'session/rows :id "s-1" :waiting ["Also" "/rename lake"])
       (ss-sees "Two of them") (ss-sees "you  waiting\nAlso\n/rename lake\n")
       (should (eobp))
       (ss-hear 'session/rows :id "s-1" :rows (ss-rows '("9" "you" "Also")) :waiting [])
       (ss-sees "Also\n") (ss-misses "waiting") (ss-misses "/rename lake")
       ;; It wasn't taken: it can be sent again, before what is written since.
       (ut-type "M o r e")
       (funcall (nth 3 asked) '(:code -1 :message "that session is gone"))
       (should (equal (gossip-ui--draft) "Also gq\nit\nMore")))
     (gossip-session-send)
     (should (equal (plist-get (nth 1 (ut-take 'session/send)) :text) "Also gq\nit\nMore"))
     (ut-type "SPC RET")
     (should-not (ut-take 'session/send)))))

(ert-deftest ss-what-is-written-stays-while-it-goes-on ()
  (ss-with 80
    (ut-type "a SPC b C-b")
    (dolist (params (list '(:write " more") (list :rows (ss-rows '("9" "claude" "Done")) :written t) '(:waiting []) '(:fresh t :rows [])))
      (apply #'ss-hear 'session/rows :id "s-1" params)
      (should (equal (gossip-ui--draft) "a b"))
      (should (looking-at-p "b\\'")))
    ;; Above it nothing can be changed.
    (goto-char (1- gossip-ui--input))
    (should-error (delete-char -1) :type 'text-read-only)
    (should-error (delete-region (point-min) (point-max)) :type 'text-read-only)))

(ert-deftest ss-its-commands ()
  (ss-with 80
    (ss-live
     (ut-type "/ r e l TAB")
     (should (equal (gossip-ui--draft) "/release"))
     (ut-type "RET")
     (should (equal (plist-get (nth 1 (ut-take 'session/send)) :text) "/release"))
     (insert "/re")
     (let ((all (gossip-sessions--commands)))
       (should (equal (all-completions "/re" (nth 2 all)) '("/rename" "/release")))
       (should (string-search "Get a release ready" (funcall (plist-get (nthcdr 3 all) :annotation-function) "/release"))))
     ;; What a command gets is not one.
     (insert "name /re")
     (should-not (gossip-sessions--commands)))))

(ert-deftest ss-enter-does-what-fits-where-one-is ()
  (ss-with 80
    (ss-live
     (goto-char (point-min)) (search-forward "2 tool calls") (ut-type "RET")
     (ss-sees "cargo build") (should (string-prefix-p "▾" (ss-line)))
     (goto-char (point-min)) (ut-type "RET")
     (should (eobp))
     (should-not ut-asked))))

(ert-deftest ss-stopping-it ()
  (ss-with 80
    (ss-live
     (ut-type "C-c C-k")
     (should (equal (nth 1 (ut-take 'session/stop)) '(:id "s-1")))
     (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/x" :state "idle" :last "" :ts 5.0 :takes t)
     (should (string-search "does nothing now" (cadr (should-error (gossip-session-stop) :type 'user-error))))
     (should-not (ut-take 'session/stop))))
  (st-with 120
    (ss-live
     (st-to "physics") (ut-type "x")
     (should (equal (nth 1 (ut-take 'session/stop)) '(:id "s-1")))))
  ;; Several.
  (st-with 120
    (ss-live
     (pcase-dolist (`(,id ,name ,state) '(("s-3" "marsh" "idle") ("s-4" "hill" "working")))
       (ss-hear 'session/changed :id id :name name :folder "/x" :state state :last "" :ts 5.0 :takes t))
     (dolist (name '("hill" "marsh" "physics")) (st-to name) (ut-type "m"))
     (ut-type "x")
     (let ((one (ut-take 'session/stop)) (two (ut-take 'session/stop)) said)
       (should (equal (list (nth 1 one) (nth 1 two)) '((:id "s-4") (:id "s-1"))))
       (cl-letf (((symbol-function 'message) (lambda (&rest all) (setq said (apply #'format all)))))
         (funcall (nth 2 one) '(:ok t)))
       (should (equal said "Told hill and physics to stop.  marsh does nothing now")))))
  ;; It ends just before the key, which wasn't meant for the next one.
  (st-with 120
    (ss-live
     (ss-hear 'session/changed :id "s-3" :name "quarry" :folder "/x" :state "working" :last "" :ts 5.0 :takes t)
     (st-to "physics")
     (ss-hear 'session/gone :id "s-1")
     (should (string-search "quarry" (st-line)))
     (should (string-search "is gone" (cadr (should-error (ut-type "x") :type 'user-error))))
     (should-not (ut-take 'session/stop))
     (setq gossip-status--fell (- (float-time) 2))
     (ut-type "x")
     (should (equal (nth 1 (ut-take 'session/stop)) '(:id "s-3"))))))

(ert-deftest ss-nothing-is-written-where-nobody-reads-it ()
  (ss-with 80
    (ss-live
     (ss-old "working")
     (ss-misses "›")
     (should-not (overlay-get gossip-ui--hint 'after-string))
     (let ((before (ut-text)))
       (dolist (keys '("a" "RET" "C-y" "C-c C-k"))
         (should (string-search "Start it again" (cadr (should-error (ut-type keys) :type 'user-error)))))
       (should (equal (ut-text) before)))
     (should-not ut-asked)
     (st-back) (st-to "physics")
     (dolist (key '("r" "x"))
       (should (string-search "Start it again" (cadr (should-error (ut-type key) :type 'user-error))))))))

(ert-deftest ss-a-draft-outlives-its-session ()
  (ss-with 80
    (ss-live
     (ut-type "a b c")
     (ss-hear 'session/gone :id "s-1")
     (should (equal (gossip-ui--draft) "abc"))
     (ss-sees "you  not sent")
     (should (string-search "physics ended" (cadr (should-error (ut-type "RET") :type 'user-error))))
     (should (equal (gossip-ui--draft) "abc"))
     (should-not (ut-take 'session/send)))))

(ert-deftest ss-what-it-did-not-get-comes-back ()
  (let ((back (lambda (what)
                (st-back) (st-to "physics ended") (ut-type "RET")
                (should (equal (gossip-ui--draft) what))
                (kill-buffer))))
    ;; Refused after it ended, and after this buffer was closed.
    (ss-with 80
      (ss-live
       (insert "Sent from in there") (ut-type "RET")
       (let ((asked (ut-take 'session/send)))
         (kill-buffer)
         (ss-hear 'session/gone :id "s-1")
         (funcall (nth 3 asked) '(:code -1 :message "that session is gone"))
         (funcall back "Sent from in there"))))
    (st-with 120
      (ss-live
       ;; The same, from the page.
       (cl-letf (((symbol-function 'read-string) (lambda (&rest _) "Sent from the page")))
         (st-to "physics") (ut-type "r"))
       (funcall (nth 3 (ut-take 'session/send)) '(:code -1 :message "that is too long"))
       (ss-hear 'session/gone :id "s-1")
       (funcall back "Sent from the page")
       ;; It was passed on, but the session ended before it got there.
       (ss-hear 'session/lost :id "s-9" :name "physics" :text "Just before")
       (ss-hear 'session/gone :id "s-9")
       (funcall back "Just before")))))

(ert-deftest ss-what-comes-back-splits-nothing ()
  (ss-with 80
    (gossip-ui--give-back "Run the tests")
    (goto-char (point-max)) (insert " please")
    (gossip-ui--give-back "Then the docs")
    (should (equal (gossip-ui--draft) "Run the tests please\nThen the docs"))))

(ert-deftest ss-undo-while-it-goes-on ()
  (ss-with 80
    (ss-live
     (buffer-enable-undo)
     (dolist (silent '(nil t))
       (dolist (w '("zero" " one" " two" " three")) (undo-boundary) (insert w))
       (undo-boundary)
       (delete-region (+ gossip-ui--input 5) (+ gossip-ui--input 9))
       (let ((news (lambda () (ss-hear 'session/rows :id "s-1" :write "abcdef ghi\n"))))
         ;; The letter before waits for its accent, as input methods do it.
         (if silent (with-silent-modifications (funcall news) (funcall news)) (funcall news))
         (should (equal (gossip-ui--draft) "zero two three"))
         (let ((above (buffer-substring-no-properties (point-min) gossip-ui--input)))
           (ut-type "C-_ C-_ C-_")
           (should (equal (gossip-ui--draft) "zero one"))
           (should (equal (buffer-substring-no-properties (point-min) gossip-ui--input) above))))
       (funcall (lambda () (delete-region gossip-ui--input (point-max))))))))

(ert-deftest ss-what-is-no-letter-does-not-stop-it ()
  (ss-with 80
    (ss-live
     (insert "caf" (string (unibyte-char-to-multibyte #o351)) " " (string #xd83d) "é 😀")
     (ut-type "RET")
     (let ((text (plist-get (nth 1 (ut-take 'session/send)) :text)))
       (should (equal text "caf\ufffd \ufffdé 😀"))
       (should (json-serialize (list :text text)))))))

(ert-deftest ss-a-command-is-chosen-while-it-goes-on ()
  (ss-with 80
    (ss-live
     (ut-type "/ r e TAB")
     (should (get-buffer "*Completions*"))
     (ss-hear 'session/rows :id "s-1" :write "abcdef ghi\n")
     (with-selected-window (get-buffer-window "*Completions*")
       (goto-char (point-min)) (search-forward "/release") (backward-char 2)
       (choose-completion))
     (should (equal (gossip-ui--draft) "/release"))
     (gossip-session-send)
     ;; In the middle of one, all of it is completed.
     (insert "/relase") (backward-char 3)
     (ut-type "TAB")
     (should (string-prefix-p "/rel" (gossip-ui--draft)))
     (should-not (string-search "ase" (substring (gossip-ui--draft) 0 -3)))
     (delete-region gossip-ui--input (point-max))
     (insert "/release") (backward-char 4)
     (ut-type "TAB")
     (should (equal (gossip-ui--draft) "/release")))))

(ert-deftest ss-whatever-writes-goes-to-the-last-line ()
  (ss-with 80
    (ss-live
     (ut-type "a")
     (dolist (keys '("M-RET" "C-o" "C-q x" "M-j"))
       (goto-char (point-min))
       (ut-type keys))
     (should (string-prefix-p "a\n\n" (gossip-ui--draft)))
     (should (string-search "x" (gossip-ui--draft)))
     ;; What is selected there isn't replaced by what is typed from above.
     (delete-region gossip-ui--input (point-max))
     (insert "one two")
     (let ((was delete-selection-mode))
       (unwind-protect
           (progn
             (delete-selection-mode 1)
             (push-mark (+ gossip-ui--input 3) t t)
             (goto-char (point-min))
             (ut-type "x")
             (should (equal (gossip-ui--draft) "one twox")))
         (delete-selection-mode (if was 1 -1)))))))

(ert-deftest ss-narrowed-it-goes-on ()
  (ss-with 80
    (insert "abc")
    (goto-char (point-min))
    (narrow-to-region (point-min) (line-end-position 3))
    (ss-hear 'session/rows :id "s-1" :write "more of it\n")
    (should (equal (gossip-ui--draft) "abc"))
    (should (buffer-narrowed-p))
    (widen)
    (ss-sees "more of it")))

(ert-deftest ss-writing-to-it-from-the-page ()
  (st-with 120
    (ss-live
     (let (asked)
       (cl-letf (((symbol-function 'read-string) (lambda (prompt &rest _) (setq asked prompt) "Also the docs")))
         (st-to "physics") (ut-type "r")
         (should (equal asked "To physics, as if you had typed it there: "))
         (should (equal (nth 1 (ut-take 'session/send)) '(:id "s-1" :text "Also the docs")))
         ;; Each gets it their way, one from before the update as a message.
         (st-to "physics") (ut-type "m") (st-to "books") (ut-type "m r")
         (should (string-search "physics and claude" asked))
         (should (equal (plist-get (nth 1 (ut-take 'session/send)) :id) "s-1"))
         (should (equal (plist-get (nth 1 (ut-take 'msg/send)) :to) "gsp1-me/claude")))))))

(ert-deftest ss-while-the-daemon-is-away-nothing-is-said-to-be-over ()
  (ss-with 80
    (ss-live
     (gossip-ui--stopped)
     (ss-draw)
     (should (string-search "not connected" (gossip-sessions--header)))
     (ss-sees "you  waiting")
     (ut-type "h i")
     (should (equal (gossip-ui--draft) "hi"))
     (gossip-status--started)
     (should (string-search "not connected" (gossip-sessions--header)))
     (funcall (nth 2 (ut-take 'session/list)) [])
     (ss-draw)
     ;; Its helper links again a moment after us: until then it isn't over.
     (should (string-search "not connected" (gossip-sessions--header)))
     (ss-sees "you  waiting")
     (gossip-sessions--settle)
     (ss-draw)
     (should (string-search "ended" (gossip-sessions--header)))
     (ss-sees "you  not sent")
     (should (equal (gossip-ui--draft) "hi")))))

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
           (watch (lambda (b) (when (car b) (push (car b) drawn)))) ; not where one writes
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
        (pcase (random 4)
          (0 (ss-hear 'session/rows :id "s-1" :waiting (aref [[] ["a"] ["/b" "c\nd"]] (random 3))))
          (1 (goto-char (point-max)) (insert "x")))
        (let ((now (ss-looks)))
          (setq gossip-sessions--drawn nil)
          (gossip-sessions--draw)
          (should (equal (car now) (car (ss-looks))))
          (should (equal (gossip-ui--draft) (make-string (length (gossip-ui--draft)) ?x)))
          (should (gossip-ui--same-p (car now) (buffer-string))))))))

(ert-deftest ss-g-asks-for-everything-again ()
  (st-with 100
    (st-to "physics") (ut-type "RET")
    (funcall (nth 3 (ut-take 'session/watch)) '(:code -1 :message "that session is gone"))
    (setq ut-asked nil)
    (cl-letf (((symbol-function 'gossip-ensure) #'ignore)) (ut-type "C-c C-r"))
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

;;; What it asks is answered here

(defmacro ss-asked (on &rest body)
  "Run BODY on the line of the session that asks; allowing is switched ON."
  (declare (indent 1))
  `(st-with 120
     (ss-live
      (ss-hear 'session/approving :on ,(if on t :json-false))
      (st-to "site asks")
      (unwind-protect (let ((gossip-answer--moment 0) (gossip-ui--told nil)) ,@body)
        (when (get-buffer gossip-answer--buffer) (kill-buffer gossip-answer--buffer))))))

(defun ss-asks (&rest ask)
  (ss-hear 'session/changed :id "s-2" :name "site" :folder "/srv/docs" :state "asks" :last "" :ts 5.0 :takes t :ask ask))

(defun ss-said ()
  "What was answered; nothing else was."
  (let ((asked (ut-take 'session/answer)))
    (unless asked (ert-fail "nothing was answered"))
    (should-not (ut-take 'session/answer))
    (nth 1 asked)))

(defun ss-gone () (should-not (get-buffer gossip-answer--buffer)))

(defun ss-error (key)
  "What KEY complains about."
  (cadr (should-error (ut-type key) :type 'user-error)))

(defun ss-wrote (words key &optional while)
  "Write WORDS after KEY; WHILE one does, call that."
  (cl-letf (((symbol-function 'read-string) (lambda (&rest _) (when while (funcall while)) words))) (ut-type key)))

(defun ss-kept (words)
  "WORDS are where one writes to the session."
  (with-current-buffer (gossip-sessions--buffer "s-2")
    (should (equal (gossip-ui--draft) words))
    (kill-buffer)))

(ert-deftest ss-what-it-asks-is-answered-on-the-page ()
  (ss-asked t
    (ut-type "a")
    (mapc #'ss-sees '("site asks: Bash: Remove the old build" "rm -r dist" "rm -r cache" "y  Allow it, this once" "a  Always allow"
                      "n  Refuse it" "w  Refuse it, and say what to do instead"))
    (should-not (ut-take 'session/answer))
    (ut-type "y")
    (should (equal (ss-said) '(:id "s-2" :ask 7 :allow t)))
    (ss-gone)
    ;; What it may do from then on is shown before it may.
    (ut-type "a") (ss-misses "Bash(rm -r *)")
    (ut-type "a")
    (mapc #'ss-sees '("without asking" "Bash(rm -r *)" "y  Allow it in this session" "g  Allow it for good" "For good: in every session in this project."))
    (should-not (ut-take 'session/answer))
    (ut-type "g")
    (should (equal (ss-said) '(:id "s-2" :ask 7 :allow t :always "saved")))
    (ut-type "a") (ut-type "a") (ut-type "y")
    (should (equal (plist-get (ss-said) :always) "session"))
    (ut-type "a") (ut-type "n")
    (should (equal (ss-said) '(:id "s-2" :ask 7 :allow :json-false)))
    (st-to "site asks")
    (ut-type "d")
    (should (equal (ss-said) '(:id "s-2" :ask 7 :allow :json-false)))
    (ut-type "a")
    (cl-letf (((symbol-function 'read-string) (lambda (&rest _) " Use make "))) (ut-type "w"))
    (let ((asked (ut-take 'session/answer)))
      (should (equal (nth 1 asked) '(:id "s-2" :ask 7 :allow :json-false :text "Use make"))))
    ;; RET does what the line says, and nothing elsewhere.
    (ut-type "a")
    (should (string-search "Press one of the keys" (cadr (should-error (ut-type "RET") :type 'user-error))))
    (ut-type "TAB") (ut-type "TAB")
    (should (string-search "Always allow" (st-line)))
    (ut-type "<backtab>") (ut-type "<backtab>")
    (should (string-search "say what to do instead" (st-line)))
    (ut-type "TAB") (ut-type "RET")
    (should (equal (plist-get (ss-said) :allow) t))
    (st-to "site asks")
    ;; Without always there is none.
    (ss-asks :id 8 :kind "allow" :tool "Bash" :text "x" :input "x")
    (ut-type "a") (ss-misses "Always")
    (should-error (ut-type "a") :type 'user-error)
    (should-not (ut-take 'session/answer))))

(ert-deftest ss-allowing-is-off-until-it-is-switched-on ()
  (ss-asked nil
    (ut-type "a") (ss-sees "a  Always allow such things  first this has to be switched on")
    (ut-type "a") (ss-sees "Allow things from here?") (ut-type "q") (ss-gone)
    ;; A key that is held down is no yes to both.
    (ut-type "a") (ut-type "y") (ss-error "y")
    (ss-sees "Allow things from here?") (ss-sees "Any program that runs under your name")
    (should-not (or (ut-take 'session/answer) (ut-take 'session/approving)))
    (ut-type "n") (ss-gone)
    (ut-type "a") (ut-type "y") (ut-type "s")
    (should (equal (nth 1 (ut-take 'session/approving)) '(:on t)))
    ;; That was a yes to the switch, not to the command.
    (should-not (ut-take 'session/answer))
    (ss-sees "rm -r cache")
    (ut-type "y")
    (should (equal (plist-get (ss-said) :allow) t))
    ;; Switched off elsewhere while the rules are in view.
    (ut-type "a") (ut-type "a") (ss-sees "without asking")
    (ss-hear 'session/approving :on :json-false)
    (ut-type "g") (ss-sees "Allow things from here?")
    (should-not (ut-take 'session/answer))
    (ut-type "q")
    ;; Refusing needs no switch.
    (st-to "site asks") (ut-type "d")
    (should (equal (plist-get (ss-said) :allow) :json-false))
    ;; And in the settings, both ways.
    (gossip-answer-switch) (ss-sees "Allow things from here?") (ut-type "s")
    (should (equal (nth 1 (ut-take 'session/approving)) '(:on t)))
    (ss-gone)
    (gossip-answer-switch)
    (should (equal (nth 1 (ut-take 'session/approving)) '(:on :json-false)))
    (ss-gone)))

(ert-deftest ss-another-request-is-never-answered-by-mistake ()
  (ss-asked t
    (ut-type "a")
    (ss-asks :id 8 :kind "allow" :tool "Bash" :text "Push" :input "git push")
    ;; Keys that were meant for it do nothing, nor to what is behind it.
    (ss-sees "site no longer asks that") (ss-misses "rm -r")
    (dolist (key '("y" "n" "w" "RET")) (should (string-search "no longer asks" (ss-error key))))
    (should-not (ut-take 'session/answer))
    (ut-type "q") (ss-gone)
    (st-to "site asks") (ut-type "a") (ss-sees "git push")
    ;; Others that come behind it change nothing.
    (ss-asks :id 8 :kind "allow" :tool "Bash" :text "Push" :input "git push" :more 2)
    (ss-sees "git push")
    (ut-type "q") (ut-type "a") (ss-sees "It asks 2 more after this.")
    (ss-hear 'session/gone :id "s-2")
    (ss-sees "no longer asks")))

(ert-deftest ss-what-was-not-seen-is-not-refused ()
  (ss-asked t
    (let ((gossip-answer--moment 1) (site (lambda () (gossip-sessions--with "s-2"))))
      (ss-asks :id 8 :kind "allow" :tool "Bash" :text "Push" :input "git push")
      (dotimes (_ 3)
        (plist-put (funcall site) :ask-at (- (float-time) 0.9))
        (should (string-search "look at it first" (ss-error "d"))))
      (should-not (ut-take 'session/answer))
      (plist-put (funcall site) :ask-at (- (float-time) 1.1))
      ;; What comes behind it makes it no newer.
      (ss-asks :id 8 :kind "allow" :tool "Bash" :text "Push" :input "git push" :more 1)
      (ut-type "d")
      (should (equal (plist-get (ss-said) :ask) 8))
      ;; Nor what comes under the cursor because it is gone: someone's file.
      (ss-asks)
      (gossip-status--draw)
      (dotimes (_ 3) (should (string-search "is gone" (ss-error "d"))))
      (should-not (ut-take 'file/respond)))))

(ert-deftest ss-several-are-refused-at-once ()
  (ss-asked t
    (let ((said "") (gossip-answer--moment 1)
          (physics (lambda () (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/srv/physics" :state "asks" :last "" :ts 5.0 :takes t
                                       :ask '(:id 5 :kind "allow" :tool "Bash" :text "Build it" :input "make"))))
          (seen (lambda () (dolist (s gossip-sessions--all) (plist-put s :ask-at 0)))))
      (cl-letf (((symbol-function 'message) (lambda (f &rest args) (when f (setq said (apply #'format f args))))))
        (funcall seen)
        (funcall physics) (gossip-status--draw)
        (dolist (what '("physics asks" "site asks" "offers a file")) (st-to what) (ut-type "m"))
        ;; One of them nobody has seen yet: then nothing happens, and all stay marked.
        (should (string-search "physics asks something new" (ss-error "d")))
        (should-not (or (ut-take 'session/answer) (ut-take 'file/respond)))
        (should (length= gossip-status--marked 3))
        (funcall seen)
        (ut-type "d")
        (should (ut-take 'file/respond))
        (let (asked)
          (while (setq asked (ut-take 'session/answer))
            (if (equal (plist-get (nth 1 asked) :ask) 5) (funcall (nth 3 asked) '(:code -1 :message "that was answered already"))
              (funcall (nth 2 asked) '(:ok t)))))
        (should (string-search "physics: that was answered already" said))
        (should (string-search "site waits for you" said))
        ;; One that only its terminal can answer.
        (setq gossip-ui--told nil)
        (ss-asks :tool "Bash" :text "x" :input "x") (gossip-status--draw)
        (funcall seen)
        (dolist (what '("physics asks" "site asks")) (st-to what) (ut-type "m"))
        (ut-type "d")
        (should (equal (plist-get (ss-said) :id) "s-1"))
        (should (string-search "Answer site in the terminal" said))))))

(ert-deftest ss-own-words-are-never-lost ()
  (let ((next (lambda () (ss-asks :id 8 :kind "allow" :tool "Bash" :text "Push" :input "git push")))
        (two [(:question "Which?" :options [["A" ""] ["B" ""]] :many :json-false) (:question "When?" :options [["A" ""] ["B" ""]] :many :json-false)]))
    ;; It is over while one writes.
    (ss-asked t
      (ut-type "a") (ss-wrote "Use make" "w" next)
      (should-not (ut-take 'session/answer))
      (ss-sees "What you wrote is kept there")
      (ss-kept "Use make"))
    ;; It is over, and one wrote nothing.
    (ss-asked t
      (ut-type "a")
      (should-error (ss-wrote "" "w" next) :type 'user-error)
      (ss-sees "no longer asks") (ss-misses "kept"))
    ;; Another app was first.
    (ss-asked t
      (ut-type "a") (ss-wrote "Use make" "w")
      (funcall (nth 3 (ut-take 'session/answer)) '(:code -1 :message "that was answered already"))
      (ss-kept "Use make"))
    ;; It is over at the second question, or one closes it there.
    (dolist (end (list next (lambda () (ut-type "q"))))
      (ss-asked nil
        (ss-asks :id 9 :kind "question" :tool "Question" :text "x" :input "" :questions two)
        (ut-type "a") (ss-wrote "Long and careful" "o") (ss-sees "When?")
        (funcall end)
        (should-not (ut-take 'session/answer))
        (ss-kept "Long and careful")))
    ;; What is written for one never goes to another.
    (ss-asked t
      (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/srv/physics" :state "asks" :last "" :ts 5.0 :takes t
               :ask '(:id 5 :kind "allow" :tool "Bash" :text "Build it" :input "make"))
      (ut-type "a")
      (ss-wrote "Use make" "w" (lambda () (should (string-search "Finish what you write for site" (cadr (should-error (gossip-answer '("s-1")) :type 'user-error))))))
      (should (equal (ss-said) '(:id "s-2" :ask 7 :allow :json-false :text "Use make"))))))

(ert-deftest ss-all-that-will-run-can-be-read ()
  (ss-asked t
    (ss-asks :id 9 :kind "allow" :tool "Bash" :text "x" :input (mapconcat (lambda (i) (format "step %d." i)) (number-sequence 0 99) "\n"))
    (ut-type "a")
    (dotimes (i 100) (ss-sees (format "step %d.\n" i)))
    (should (= (point) (point-min)))
    (should (string-search "more below" header-line-format))
    ;; Without a screen Emacs says that nothing is in view.
    (cl-letf (((symbol-function 'pos-visible-in-window-p) (lambda (&rest _) t)))
      (gossip-answer--say-more))
    (should-not header-line-format)))

(ert-deftest ss-questions-are-answered ()
  (ss-asked nil
    (ss-asks :id 9 :kind "question" :tool "Question" :text "Which colour?" :input ""
             :questions [(:question "Which colour?" :options [["Red" "warm, and seen from far away"] ["Blue" ""]] :many :json-false)])
    (ut-type "a")
    (mapc #'ss-sees '("Which colour?" "1. Red: warm, and seen from far away" "2  Blue" "o  Something else" "n  Don't answer"))
    (ut-type "2")
    (should (equal (ss-said) '(:id "s-2" :ask 9 :allow t :answers ["Blue"])))
    (ut-type "a")
    (cl-letf (((symbol-function 'read-string) (lambda (&rest _) "Green, as grass"))) (ut-type "o"))
    (should (equal (plist-get (ss-said) :answers) ["Green, as grass"]))
    (ut-type "a") (ut-type "n")
    (should (equal (ss-said) '(:id "s-2" :ask 9 :allow :json-false)))
    ;; One after the other, and several answers to one of them.
    (ss-asks :id 10 :kind "question" :tool "Question" :text "x" :input ""
             :questions [(:question "Which sizes?" :options [["S" ""] ["M" ""] ["L" ""]] :many t)
                         (:question "When?" :options [["Now" ""] ["Later" ""]] :many :json-false)])
    (st-to "site asks")
    (ut-type "a") (ss-sees "1 of 2")
    (should (string-search "Mark at least one" (cadr (should-error (ut-type "RET") :type 'user-error))))
    (ut-type "3") (ut-type "1") (ut-type "2") (ss-sees "[x] M")
    (ut-type "2") (ss-sees "[x] S") (ss-sees "[ ] M")
    (ut-type "RET") (ss-sees "2 of 2") (ss-sees "When?")
    (ut-type "1")
    (should (equal (plist-get (ss-said) :answers) ["S, L" "Now"]))
    (ut-type "a") (ut-type "1")
    (cl-letf (((symbol-function 'read-string) (lambda (&rest _) "XXL"))) (ut-type "o"))
    (ut-type "2")
    (should (equal (plist-get (ss-said) :answers) ["S, XXL" "Later"]))))

(ert-deftest ss-a-plan-is-approved ()
  (ss-asked t
    (ss-asks :id 9 :kind "plan" :tool "Plan" :text "Greet them" :input "# Greet them\n\n1. Write hello.txt")
    (ut-type "a") (ss-sees "1. Write hello.txt") (ss-sees "Approve it") (ss-misses "Always")
    (ut-type "y")
    (should (equal (ss-said) '(:id "s-2" :ask 9 :allow t)))))

(ert-deftest ss-it-is-answered-in-the-session-too ()
  (ss-with 80
    (ss-live
     (should (string-search "asks nothing" (cadr (should-error (ut-type "C-c C-a") :type 'user-error))))
     (ss-hear 'session/approving :on t)
     (ss-hear 'session/changed :id "s-1" :name "physics" :folder "/x" :state "asks" :last "" :ts 5.0 :takes t
              :ask '(:id 9 :kind "allow" :tool "Bash" :text "Remove it" :input "rm -r old"))
     (ss-sees "C-c C-a answers it")
     (ut-type "C-c C-a") (ut-type "y")
     (should (equal (ss-said) '(:id "s-1" :ask 9 :allow t)))
     (should (derived-mode-p 'gossip-session-mode))
     ;; A box for it that is still there is closed first: it was refused here.
     (ut-type "C-c C-a") (ut-type "q")
     (ss-gone)
     (let ((here (current-buffer)))
       (ut-type "C-c C-a")
       (should (get-buffer "*gossip answer*"))
       (pop-to-buffer here))
     (should (string-search "look at it first" (ss-error "C-c C-d")))
     (plist-put (gossip-sessions--with "s-1") :ask-at 0)
     (ut-type "C-c C-d")
     (ss-gone)
     (should (equal (ss-said) '(:id "s-1" :ask 9 :allow :json-false))))))

(ert-deftest ss-what-only-the-terminal-can-answer ()
  (ss-asked t
    (ss-asks :tool "Bash" :text "x" :input "x")
    (dolist (key '("a" "d"))
      (should (string-search "terminal it runs in" (cadr (should-error (ut-type key) :type 'user-error)))))
    (should-not (ut-take 'session/answer))))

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
