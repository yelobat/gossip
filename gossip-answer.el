;;; gossip-answer.el --- Answer what Claude asks in a session, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; Claude asks the person questions, and whether it may do what it may not do
;; by itself.  A buffer here shows all of one request and takes the answer to
;; that one: if it is answered elsewhere, the buffer says so until it is closed.
;;
;;; Code:

(require 'gossip-ui)
(require 'text-property-search)

(declare-function gossip-sessions--with "gossip-sessions")
(declare-function gossip-sessions--asks "gossip-sessions")
(declare-function gossip-sessions--give-back "gossip-sessions")
(declare-function gossip-status--join "gossip-status")

(defconst gossip-answer--buffer "*gossip answer*" "The buffer with what is answered now.")
(defvar gossip-answer--approving nil "Whether one may allow here what Claude asks to do.")
(defvar gossip-answer--moment 1 "For so many seconds what is asked anew can't be refused: nobody saw it yet.")

(defvar-local gossip-answer--id nil "The session that asks, or nil if this is only about the switch.")
(defvar-local gossip-answer--ask nil "What it asked when one went to it.")
(defvar-local gossip-answer--at 'ask
  "What is shown: `ask', `always' for what it could do from then on, or `switch'.")
(defvar-local gossip-answer--said nil "The answers to the questions before this one, the last first.")
(defvar-local gossip-answer--on nil "The options that are marked, by their place.")
(defvar-local gossip-answer--choices nil "What can be chosen: (KEY NAME NOTE FUNCTION) each.")
(defvar-local gossip-answer--writing nil "Whether one is writing an answer in the minibuffer.")
(defvar-local gossip-answer--own nil
  "What one wrote for it oneself, the last first: it is never lost.")
(defvar-local gossip-answer--over nil "Once it is over, what to say of it.")

(defvar gossip-answer-mode-map
  (let ((map (make-sparse-keymap)))
    (dolist (key (append "123456789yagnows" nil)) (define-key map (vector key) #'gossip-answer-key))
    (define-key map (kbd "q") #'gossip-answer-quit)
    (define-key map (kbd "RET") #'gossip-answer-choose)
    (define-key map (kbd "TAB") #'gossip-answer-next)
    (define-key map (kbd "<backtab>") #'gossip-answer-previous)
    (define-key map [mouse-2] #'gossip-answer-click)
    (define-key map [follow-link] 'mouse-face)
    map)
  "Keymap for `gossip-answer-mode'.")

(define-derived-mode gossip-answer-mode special-mode "Gossip-Answer"
  "What a session of Claude Code asks, and how it can be answered.
\\{gossip-answer-mode-map}"
  (setq-local word-wrap t)
  (setq-local truncate-lines nil)
  (setq-local truncate-partial-width-windows nil)
  (setq-local bidi-paragraph-direction 'left-to-right)
  (add-hook 'window-configuration-change-hook #'gossip-answer--say-more nil t)
  (add-hook 'post-command-hook #'gossip-answer--say-more nil t))

(defun gossip-answer--say-more ()
  "Say so if there is more below: what is not in view is never left unsaid."
  ;; After a command, or before a window of another size is drawn.  Not while it
  ;; is drawn: this would end that.
  (when-let* ((window (get-buffer-window)))
    ;; It scrolls to the cursor first.
    (unless (pos-visible-in-window-p (window-point window) window) (redisplay))
    (setq header-line-format
          (unless (pos-visible-in-window-p (point-max) window t)
            (propertize " There is more below: SPC" 'face 'gossip-accent-face)))))

(defun gossip-answer--now (id)
  "What the session with ID asks, if that can be answered here."
  (when-let* ((ask (plist-get (gossip-sessions--with id) :ask)))
    (and (plist-get ask :id) ask)))

(defun gossip-answer (ids)
  "Show what the first of the sessions with IDS asks, and take the answer."
  (let ((id (seq-find #'gossip-answer--now ids)))
    (unless id (user-error "Answer it in the terminal it runs in"))
    (gossip-answer--show id (gossip-answer--now id) 'ask)))

(defun gossip-answer--show (id ask at)
  "Show ASK of the session with ID; AT says what of it."
  (let ((buffer (get-buffer-create gossip-answer--buffer)))
    (with-current-buffer buffer
      (when gossip-answer--writing (user-error "Finish what you write for %s first" (gossip-answer--name)))
      (gossip-answer--keep)
      (gossip-answer-mode)
      (setq gossip-answer--id id gossip-answer--ask ask gossip-answer--at at)
      (gossip-answer--draw))
    (pop-to-buffer buffer '((display-buffer-reuse-window display-buffer-below-selected)
                            (window-height . (lambda (w) (fit-window-to-buffer w (/ (frame-height) 2))))))
    (goto-char (point-min))
    (gossip-answer--say-more)))

(defun gossip-answer--name ()
  "Who asks."
  (gossip-ui--line (plist-get (gossip-sessions--with gossip-answer--id) :name)))

(defun gossip-answer--question ()
  "The question one is at."
  (let ((all (append (plist-get gossip-answer--ask :questions) nil)))
    (nth (length gossip-answer--said) all)))

(defun gossip-answer--many-p ()
  "Whether several answers can be marked."
  (and (eq gossip-answer--at 'ask) (gossip-ui--true (plist-get (gossip-answer--question) :many))))

(defun gossip-answer--labels ()
  "The options of the question one is at."
  (mapcar (lambda (o) (gossip-ui--line (elt o 0))) (plist-get (gossip-answer--question) :options)))

(defconst gossip-answer--about
  (concat "Claude then does what you allow here, as if you had said yes in its terminal.  "
          "Any program that runs under your name on this computer can use gossip as well"
          (if (eq system-type 'gnu/linux)
              ".  What a Claude session starts is refused, but a program that means harm can get around that."
            ", also one that a Claude session starts: on this system gossip can't tell them apart."))
  "What switching it on means.")

(defun gossip-answer--list ()
  "What can be chosen now."
  (let* ((refuse (lambda () (gossip-answer--pass (list :allow :json-false) "Refused.  %s waits for you")))
         (at (lambda (at) (lambda () (setq gossip-answer--at at) (gossip-answer--draw) (goto-char (point-min)))))
         ;; As many whether it is switched on or not: none gets the place of another.
         (allow (lambda (key name note does)
                  (if gossip-answer--approving (list key name note does)
                    (list key name "first this has to be switched on" (funcall at 'switch))))))
    (pcase gossip-answer--at
      ;; Another letter than the one that allows: that may still be held down.
      ('switch `(("s" "Switch it on" "" ,(lambda ()
                                           (gossip-answer--approve t)
                                           (if gossip-answer--id (funcall (funcall at 'ask)) (gossip-answer--close))))
                 ("n" "Leave it off" "" ,#'gossip-answer--close)))
      ('always `(,(funcall allow "y" "Allow it in this session" "" (lambda () (gossip-answer--allow "session")))
                 ,@(when (plist-get gossip-answer--ask :saved)
                     (list (funcall allow "g" "Allow it for good" "" (lambda () (gossip-answer--allow "saved")))))))
      ((guard (gossip-answer--question))
       `(,@(seq-map-indexed (lambda (label i)
                              (list (number-to-string (1+ i))
                                    (concat (cond ((not (gossip-answer--many-p)) "") ((memq i gossip-answer--on) "[x] ") (t "[ ] ")) label) ""
                                    (lambda () (gossip-answer--option i))))
                            (seq-take (gossip-answer--labels) 9))
         ("o" "Something else, in your own words" "" ,#'gossip-answer--in-own-words)
         ("n" "Don't answer" "it stops and waits for you" ,refuse)))
      (_ (let* ((plan (equal (plist-get gossip-answer--ask :kind) "plan")) (yes (if plan "Approve it" "Allow it, this once")))
           `(,(funcall allow "y" yes (if plan "it starts to work, and asks before it changes files" "") (lambda () (gossip-answer--allow nil)))
             ,@(unless (seq-empty-p (plist-get gossip-answer--ask :always))
                 (list (funcall allow "a" "Always allow such things" "shows what exactly" (funcall at 'always))))
             ("n" "Refuse it" "it stops and waits for you" ,refuse)
             ("w" "Refuse it, and say what to do instead" "" ,#'gossip-answer--instead)))))))

(defun gossip-answer--draw ()
  "Draw what is asked, all of it, and what can be chosen."
  (let* ((inhibit-read-only t) (ask gossip-answer--ask) (question (gossip-answer--question))
         (window (get-buffer-window nil t)) (top (and window (window-start window)))
         (n (length (plist-get ask :questions))) (place (point))
         (head (lambda (s) (insert (propertize s 'face 'gossip-title-face) "\n")))
         (text (lambda (s &optional face)
                 (insert (propertize (gossip-ui--text s) 'face (or face 'default) 'line-prefix "    " 'wrap-prefix "    ") "\n"))))
    (erase-buffer)
    (pcase (if gossip-answer--over 'over gossip-answer--at)
      ('over (funcall head gossip-answer--over))
      ('switch (funcall head "Allow things from here?")
               (funcall text gossip-answer--about))
      ('always (funcall head (format "From then on %s may do this without asking:" (gossip-answer--name)))
               (seq-doseq (rule (plist-get ask :always)) (funcall text rule))
               (when-let* ((saved (plist-get ask :saved))) (funcall text (format "For good: %s." (gossip-ui--line saved)) 'gossip-dim-face)))
      ((guard question)
       (funcall head (concat (gossip-answer--name) " asks" (if (> n 1) (format ", %d of %d:" (1+ (length gossip-answer--said)) n) ":")))
       (funcall text (plist-get question :question))
       (let ((options (append (plist-get question :options) nil)))
         (when (or (length> options 9) (seq-some (lambda (o) (not (string-empty-p (elt o 1)))) options))
           (seq-do-indexed (lambda (o i) (funcall text (format "%d. %s%s" (1+ i) (elt o 0) (if (string-empty-p (elt o 1)) "" (concat ": " (elt o 1)))) 'gossip-dim-face))
                           options))))
      (_ (funcall head (format "%s asks: %s" (gossip-answer--name) (gossip-sessions--asks (gossip-sessions--with gossip-answer--id))))
         (when-let* ((more (plist-get (gossip-answer--now gossip-answer--id) :more)) ((> more 0)))
           (insert (gossip-ui--dim (format "It asks %d more after this." more)) "\n"))
         (funcall text (plist-get ask :input))))
    (insert "\n")
    (setq gossip-answer--choices (unless gossip-answer--over (gossip-answer--list)))
    (pcase-dolist (`(,key ,name ,note ,_) gossip-answer--choices)
      (insert (propertize (concat "  " (propertize key 'face 'gossip-title-face) "  " name (if (string-empty-p note) "" (concat "  " (gossip-ui--dim note))))
                          'gossip-answer-key key 'mouse-face 'highlight 'help-echo "mouse-2, or RET: choose this")
              "\n"))
    (insert (gossip-ui--dim (if (and (gossip-answer--many-p) (not gossip-answer--over)) "  Mark them with their numbers, then RET.  q closes" "  q  close")))
    (goto-char (min place (point-max)))
    (when window (set-window-start window (min top (point-max)) t))))

(defun gossip-answer-key ()
  "Choose what has the key that was pressed."
  (interactive nil gossip-answer-mode)
  (gossip-answer--choose (key-description (vector last-command-event))))

(defun gossip-answer--choose (key)
  "Choose what has KEY."
  (when gossip-answer--over (user-error "%s" gossip-answer--over))
  (funcall (nth 3 (or (assoc key gossip-answer--choices) (user-error "Nothing has that key")))))

(defun gossip-answer-choose ()
  "Choose what is on this line; or go on with the answers that are marked."
  (interactive nil gossip-answer-mode)
  (let ((key (get-text-property (line-beginning-position) 'gossip-answer-key)))
    (cond (gossip-answer--over (user-error "%s" gossip-answer--over))
          ((and (gossip-answer--many-p) (or (null key) (string-match-p "[0-9]" key)))
           (unless gossip-answer--on (user-error "Mark at least one first, with its number"))
           (gossip-answer--next (gossip-answer--marked-and "")))
          (key (gossip-answer--choose key))
          (t (user-error "Press one of the keys below")))))

(defun gossip-answer-click (event)
  "Choose what was clicked on with EVENT."
  (interactive "e" gossip-answer-mode)
  (mouse-set-point event)
  (when-let* ((key (get-text-property (line-beginning-position) 'gossip-answer-key))) (gossip-answer--choose key)))

(defun gossip-answer-next (&optional back)
  "Go to the next of what can be chosen, or with BACK the one before."
  (interactive nil gossip-answer-mode)
  (let ((from (point)))
    (forward-line 0)
    (unless (text-property-search-forward 'gossip-answer-key nil nil t)
      (goto-char (point-min))
      (text-property-search-forward 'gossip-answer-key))
    (when back
      (goto-char from)
      (forward-line 0)
      (unless (text-property-search-backward 'gossip-answer-key nil nil t)
        (goto-char (point-max))
        (text-property-search-backward 'gossip-answer-key)))
    (forward-line 0)))

(defun gossip-answer-previous ()
  "Go to the one before of what can be chosen."
  (interactive nil gossip-answer-mode)
  (gossip-answer-next t))

(defun gossip-answer--close ()
  "Done with this."
  (when-let* ((buffer (get-buffer gossip-answer--buffer)))
    (if-let* ((window (get-buffer-window buffer t))) (quit-window t window) (kill-buffer buffer))))

(defun gossip-answer--keep (&optional words)
  "Put what one wrote oneself, and WORDS, where one writes to the session.
Return what to say of it."
  (let ((all (append (reverse gossip-answer--own) (and words (not (string-empty-p words)) (list words)))))
    (setq gossip-answer--own nil)
    (if (null all) ""
      (gossip-sessions--give-back gossip-answer--id (gossip-answer--name) (string-join all "\n"))
      ".  What you wrote is kept there")))

(defun gossip-answer-quit ()
  "Close this.  Nothing is answered, and nothing one wrote is lost."
  (interactive nil gossip-answer-mode)
  (let ((name (gossip-answer--name)) (kept (gossip-answer--keep)))
    (gossip-answer--close)
    (unless (string-empty-p kept) (message "%s still waits%s" name kept))))

(defun gossip-answer--pass (answer done)
  "Pass ANSWER on and close this; say DONE once it is there."
  (gossip-ensure)
  (let ((name (gossip-answer--name)) (id gossip-answer--id) (ask (plist-get gossip-answer--ask :id)) (own (reverse gossip-answer--own)))
    (gossip-answer--close)
    (gossip-ui--ask 'session/answer (append (list :id id :ask ask) answer) (lambda (_) (gossip-ui--tell (format done name)))
                    (lambda (err)
                      (when own (gossip-sessions--give-back id name (string-join own "\n")))
                      (gossip-ui--tell (format "gossip: %s: %s%s" name (plist-get err :message) (if own ".  What you wrote is kept there" "")))))))

(defun gossip-answer--allow (always)
  "Allow it, and ALWAYS `session' or `saved' if that isn't nil."
  (gossip-answer--pass (append '(:allow t) (when always (list :always always))) "Allowed.  %s goes on"))

(defun gossip-answer--option (i)
  "The option I is the answer; or it is marked, if there can be several."
  (if (not (gossip-answer--many-p)) (gossip-answer--next (nth i (gossip-answer--labels)))
    (setq gossip-answer--on (if (memq i gossip-answer--on) (delq i gossip-answer--on) (cons i gossip-answer--on)))
    (gossip-answer--draw)))

(defun gossip-answer--marked-and (own)
  "The options that are marked, and OWN words if there are any."
  (let ((marked (cl-loop for label in (gossip-answer--labels) for i from 0 when (memq i gossip-answer--on) collect label)))
    (string-join (append marked (unless (string-empty-p own) (list own))) ", ")))

(defun gossip-answer--next (answer)
  "ANSWER is the one to this question: on to the next, or that was all."
  (push answer gossip-answer--said)
  (setq gossip-answer--on nil)
  (if (gossip-answer--question) (progn (gossip-answer--draw) (goto-char (point-min)))
    (gossip-answer--pass (list :allow t :answers (vconcat (reverse gossip-answer--said))) "Answered.  %s goes on")))

(defun gossip-answer--read (prompt then)
  "Ask for some words with PROMPT, and call THEN with them if it still asks."
  (let ((buffer (current-buffer)) (id gossip-answer--id) (name (gossip-answer--name)) (words ""))
    (unwind-protect (progn (setq gossip-answer--writing t)
                           (setq words (string-trim (read-string prompt))))
      ;; Also if one wrote nothing: it may be over since.
      (when (buffer-live-p buffer)
        (with-current-buffer buffer
          (setq gossip-answer--writing nil)
          (unless (gossip-answer--asked-p) (gossip-answer--end words)))))
    (when (string-empty-p words) (user-error "You wrote nothing"))
    (if (not (buffer-live-p buffer)) (gossip-sessions--give-back id name words)
      (with-current-buffer buffer
        (unless gossip-answer--over
          (push words gossip-answer--own)
          (funcall then words))))))

(defun gossip-answer--in-own-words ()
  "Answer in one's own words."
  (gossip-answer--read (format "%s " (gossip-ui--line (plist-get (gossip-answer--question) :question)))
                       (lambda (words) (gossip-answer--next (gossip-answer--marked-and words)))))

(defun gossip-answer--instead ()
  "Refuse it, and say what to do instead."
  (gossip-answer--read (format "Instead, %s should: " (gossip-answer--name))
                       (lambda (words) (gossip-answer--pass (list :allow :json-false :text words) "Refused.  %s was told what to do instead"))))

(defun gossip-answer-refuse (ids)
  "Refuse what the sessions with IDS ask."
  (let (all there new)
    (dolist (id ids)
      (let* ((s (gossip-sessions--with id)) (name (gossip-ui--line (plist-get s :name))) (ask (gossip-answer--now id)))
        (cond ((null ask) (push name there))
              ;; It was pressed for what was there a moment ago.
              ((< (- (float-time) (or (plist-get s :ask-at) 0)) gossip-answer--moment)
               (plist-put s :ask-at (float-time))
               (push name new))
              (t (push (list id name (plist-get ask :id)) all)))))
    (when new (user-error "%s something new: look at it first" (concat (gossip-status--join (nreverse new) t) (if (cdr new) " ask" " asks"))))
    (unless all (user-error "Answer it in the terminal it runs in"))
    (gossip-ensure)
    (when-let* ((buffer (get-buffer gossip-answer--buffer)))
      (with-current-buffer buffer
        (when (and (assoc gossip-answer--id all) (not gossip-answer--writing))
          (gossip-answer--keep)
          (gossip-answer--close))))
    (when there (gossip-ui--tell (format "Answer %s in the terminal it runs in" (gossip-status--join (nreverse there) t))))
    (pcase-dolist (`(,id ,name ,ask) (nreverse all))
      (gossip-ui--ask 'session/answer (list :id id :ask ask :allow :json-false)
                      (lambda (_) (gossip-ui--tell (format "Refused.  %s waits for you" name)))
                      (lambda (err) (gossip-ui--tell (format "gossip: %s: %s" name (plist-get err :message))))))))

(defun gossip-answer--set (on)
  "Allowing things here is switched ON or off, from wherever."
  (setq gossip-answer--approving on)
  ;; What can be chosen says so.
  (when-let* ((buffer (get-buffer gossip-answer--buffer)))
    (with-current-buffer buffer (gossip-answer--draw))))

(defun gossip-answer--approve (on)
  "What Claude asks to do can be allowed here from now on if ON."
  (gossip-ensure)
  (gossip-answer--set on)
  (gossip-ui--ask 'session/approving (list :on (or on :json-false))
                  (lambda (_) (message (if on "You can allow here what Claude asks to do" "What Claude asks to do is allowed in its terminal only")))
                  (lambda (err)
                    (gossip-answer--set (not on))
                    (message "gossip: %s" (plist-get err :message)))))

(defun gossip-answer-switch ()
  "Say whether one may allow here what Claude asks to do."
  (interactive)
  (if gossip-answer--approving (gossip-answer--approve nil) (gossip-answer--show nil nil 'switch)))

(defun gossip-answer--asked-p ()
  "Whether the session still asks what is shown here."
  (equal (plist-get gossip-answer--ask :id) (plist-get (gossip-answer--now gossip-answer--id) :id)))

(defun gossip-answer--end (&optional words)
  "This is over: say so here until it is closed.
The next key was meant for it, and for nothing behind it.
WORDS are what one has just written."
  (let ((s (gossip-sessions--with gossip-answer--id)) (kept (gossip-answer--keep words)))
    (setq gossip-answer--over
          (concat (if (equal (plist-get s :state) "not connected") "gossip is not connected now: answer it in the terminal"
                    (format "%s no longer asks that" (gossip-answer--name)))
                  kept))
    (gossip-answer--draw)
    (goto-char (point-min))
    (message "%s" gossip-answer--over)))

(defun gossip-answer--still ()
  "Say so if what is shown here was answered elsewhere.
No key may go to another request."
  (when-let* ((buffer (get-buffer gossip-answer--buffer)))
    (with-current-buffer buffer
      (unless (or (null gossip-answer--id) gossip-answer--writing gossip-answer--over (gossip-answer--asked-p))
        (gossip-answer--end)))))

(provide 'gossip-answer)
;;; gossip-answer.el ends here
