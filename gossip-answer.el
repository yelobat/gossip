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
;; that one: if it is answered elsewhere, the buffer goes.
;;
;;; Code:

(require 'gossip-ui)
(require 'text-property-search)

(declare-function gossip-sessions--with "gossip-sessions")
(declare-function gossip-sessions--asks "gossip-sessions")
(declare-function gossip-sessions--give-back "gossip-sessions")

(defconst gossip-answer--buffer "*gossip answer*" "The buffer with what is answered now.")
(defvar gossip-answer--approving nil "Whether one may allow here what Claude asks to do.")

(defvar-local gossip-answer--id nil "The session that asks, or nil if this is only about the switch.")
(defvar-local gossip-answer--ask nil "What it asked when one went to it.")
(defvar-local gossip-answer--at 'ask
  "What is shown: `ask', `always' for what it could do from then on, or `switch'.")
(defvar-local gossip-answer--said nil "The answers to the questions before this one, the last first.")
(defvar-local gossip-answer--on nil "The options that are marked, by their place.")
(defvar-local gossip-answer--choices nil "What can be chosen: (KEY NAME NOTE FUNCTION) each.")
(defvar-local gossip-answer--writing nil "Whether one is writing an answer in the minibuffer.")

(defvar gossip-answer-mode-map
  (let ((map (make-sparse-keymap)))
    (dolist (key (append "123456789yagnow" nil)) (define-key map (vector key) #'gossip-answer-key))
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
  (setq-local bidi-paragraph-direction 'left-to-right)
  (add-hook 'post-command-hook #'gossip-answer--say-more nil t))

(defun gossip-answer--say-more ()
  "Say so if there is more below: what is not in view is never left unsaid."
  ;; Not while it is drawn: this would end that.
  (when-let* ((window (get-buffer-window)))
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
  (let ((refuse (lambda () (gossip-answer--pass (list :allow :json-false) "Refused.  %s waits for you")))
        (at (lambda (at) (lambda () (setq gossip-answer--at at) (gossip-answer--draw) (goto-char (point-min))))))
    (pcase gossip-answer--at
      ('switch `(("y" "Switch it on" "" ,(lambda ()
                                           (gossip-answer--approve t)
                                           (if gossip-answer--id (funcall (funcall at 'ask)) (gossip-answer--close))))
                 ("n" "Leave it off" "" ,#'gossip-answer--close)))
      ('always `(("y" "Allow it in this session" "" ,(lambda () (gossip-answer--allow "session")))
                 ,@(when-let* ((saved (plist-get gossip-answer--ask :saved)))
                     `(("g" "Allow it for good" ,(gossip-ui--line saved) ,(lambda () (gossip-answer--allow "saved")))))))
      ((guard (gossip-answer--question))
       `(,@(seq-map-indexed (lambda (label i)
                              (list (number-to-string (1+ i))
                                    (concat (cond ((not (gossip-answer--many-p)) "") ((memq i gossip-answer--on) "[x] ") (t "[ ] ")) label) ""
                                    (lambda () (gossip-answer--option i))))
                            (seq-take (gossip-answer--labels) 9))
         ("o" "Something else, in your own words" "" ,#'gossip-answer--own)
         ("n" "Don't answer" "it stops and waits for you" ,refuse)))
      (_ (let* ((plan (equal (plist-get gossip-answer--ask :kind) "plan")) (yes (if plan "Approve it" "Allow it, this once")))
           `(,(if gossip-answer--approving (list "y" yes (if plan "it starts to work" "") (lambda () (gossip-answer--allow nil)))
                (list "y" yes "first this has to be switched on" (funcall at 'switch)))
             ,@(when (and gossip-answer--approving (not (seq-empty-p (plist-get gossip-answer--ask :always))))
                 `(("a" "Always allow such things" "shows what exactly" ,(funcall at 'always))))
             ("n" "Refuse it" "it stops and waits for you" ,refuse)
             ("w" "Refuse it, and say what to do instead" "" ,#'gossip-answer--instead)))))))

(defun gossip-answer--draw ()
  "Draw what is asked, all of it, and what can be chosen."
  (let* ((inhibit-read-only t) (ask gossip-answer--ask) (question (gossip-answer--question))
         (n (length (plist-get ask :questions))) (place (point))
         (head (lambda (s) (insert (propertize s 'face 'gossip-title-face) "\n")))
         (text (lambda (s &optional face)
                 (insert (propertize (gossip-ui--text s) 'face (or face 'default) 'line-prefix "    " 'wrap-prefix "    ") "\n"))))
    (erase-buffer)
    (pcase gossip-answer--at
      ('switch (funcall head "Allow things from here?")
               (funcall text gossip-answer--about))
      ('always (funcall head (format "From then on %s may do this without asking:" (gossip-answer--name)))
               (seq-doseq (rule (plist-get ask :always)) (funcall text rule)))
      ((guard question)
       (funcall head (concat (gossip-answer--name) " asks" (if (> n 1) (format ", %d of %d:" (1+ (length gossip-answer--said)) n) ":")))
       (funcall text (plist-get question :question))
       (let ((options (append (plist-get question :options) nil)))
         (when (seq-some (lambda (o) (not (string-empty-p (elt o 1)))) options)
           (seq-do-indexed (lambda (o i) (funcall text (format "%d. %s%s" (1+ i) (elt o 0) (if (string-empty-p (elt o 1)) "" (concat ": " (elt o 1)))) 'gossip-dim-face))
                           options))))
      (_ (funcall head (format "%s asks: %s" (gossip-answer--name) (gossip-sessions--asks (gossip-sessions--with gossip-answer--id))))
         (funcall text (plist-get ask :input))))
    (insert "\n")
    (setq gossip-answer--choices (gossip-answer--list))
    (pcase-dolist (`(,key ,name ,note ,_) gossip-answer--choices)
      (insert (propertize (concat "  " (propertize key 'face 'gossip-title-face) "  " name (if (string-empty-p note) "" (concat "  " (gossip-ui--dim note))))
                          'gossip-answer-key key 'mouse-face 'highlight 'help-echo "mouse-2, or RET: choose this")
              "\n"))
    (insert (gossip-ui--dim (if (gossip-answer--many-p) "  Mark them with their numbers, then RET.  q closes" "  q  close")))
    (goto-char (min place (point-max)))))

(defun gossip-answer-key ()
  "Choose what has the key that was pressed."
  (interactive nil gossip-answer-mode)
  (gossip-answer--choose (key-description (vector last-command-event))))

(defun gossip-answer--choose (key)
  "Choose what has KEY."
  (funcall (nth 3 (or (assoc key gossip-answer--choices) (user-error "Nothing has that key")))))

(defun gossip-answer-choose ()
  "Choose what is on this line; or go on with the answers that are marked."
  (interactive nil gossip-answer-mode)
  (let ((key (get-text-property (line-beginning-position) 'gossip-answer-key)))
    (cond ((and (gossip-answer--many-p) (or (null key) (string-match-p "[0-9]" key)))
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

(defun gossip-answer--pass (answer done &optional else)
  "Pass ANSWER on and close this; say DONE once it is there, or call ELSE."
  (gossip-ensure)
  (let ((name (gossip-answer--name)) (id gossip-answer--id) (ask (plist-get gossip-answer--ask :id)))
    (gossip-answer--close)
    (gossip-ui--ask 'session/answer (append (list :id id :ask ask) answer) (lambda (_) (message done name)) else)))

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
  (let* ((buffer (current-buffer)) (id gossip-answer--id) (name (gossip-answer--name))
         (words (unwind-protect (progn (setq gossip-answer--writing t) (string-trim (read-string prompt)))
                  (when (buffer-live-p buffer) (with-current-buffer buffer (setq gossip-answer--writing nil))))))
    (when (string-empty-p words) (user-error "You wrote nothing"))
    (if (and (buffer-live-p buffer) (with-current-buffer buffer (gossip-answer--asked-p)))
        (with-current-buffer buffer (funcall then words))
      (gossip-answer--close)
      (gossip-sessions--give-back id name words)
      (message "gossip: %s no longer asks that.  What you wrote is kept there" name))))

(defun gossip-answer--own ()
  "Answer in one's own words."
  (gossip-answer--read (format "%s " (gossip-ui--line (plist-get (gossip-answer--question) :question)))
                       (lambda (words) (gossip-answer--next (gossip-answer--marked-and words)))))

(defun gossip-answer--instead ()
  "Refuse it, and say what to do instead."
  (gossip-answer--read (format "Instead, %s should: " (gossip-answer--name))
                       (lambda (words)
                         (let ((id gossip-answer--id) (name (gossip-answer--name)))
                           (gossip-answer--pass (list :allow :json-false :text words) "Refused.  %s was told what to do instead"
                                                (lambda (err)
                                                  (gossip-sessions--give-back id name words)
                                                  (message "gossip: not sent to %s: %s" name (plist-get err :message))))))))

(defun gossip-answer-refuse (ids)
  "Refuse what the sessions with IDS ask."
  (let ((all (delq nil (mapcar (lambda (id) (when-let* ((ask (gossip-answer--now id))) (cons id (plist-get ask :id)))) ids))))
    (unless all (user-error "Answer it in the terminal it runs in"))
    (gossip-ensure)
    (when-let* ((buffer (get-buffer gossip-answer--buffer)))
      (with-current-buffer buffer
        (when (and (assoc gossip-answer--id all) (not gossip-answer--writing)) (gossip-answer--close))))
    (pcase-dolist (`(,id . ,ask) all)
      (let ((name (gossip-ui--line (plist-get (gossip-sessions--with id) :name))))
        (gossip-ui--ask 'session/answer (list :id id :ask ask :allow :json-false)
                        (lambda (_) (message "Refused.  %s waits for you" name)))))))

(defun gossip-answer--approve (on)
  "What Claude asks to do can be allowed here from now on if ON."
  (gossip-ensure)
  (setq gossip-answer--approving on)
  (gossip-ui--ask 'session/approving (list :on (or on :json-false))
                  (lambda (_) (message (if on "You can allow here what Claude asks to do" "What Claude asks to do is allowed in its terminal only")))
                  (lambda (err)
                    (setq gossip-answer--approving (not on))
                    (message "gossip: %s" (plist-get err :message)))))

(defun gossip-answer-switch ()
  "Say whether one may allow here what Claude asks to do."
  (interactive)
  (if gossip-answer--approving (gossip-answer--approve nil) (gossip-answer--show nil nil 'switch)))

(defun gossip-answer--asked-p ()
  "Whether the session still asks what is shown here."
  (equal (plist-get gossip-answer--ask :id) (plist-get (gossip-answer--now gossip-answer--id) :id)))

(defun gossip-answer--still ()
  "Close what was answered elsewhere: no key may go to another request."
  (when-let* ((buffer (get-buffer gossip-answer--buffer)))
    (with-current-buffer buffer
      (unless (or (null gossip-answer--id) gossip-answer--writing (gossip-answer--asked-p))
        (let ((name (gossip-answer--name)))
          (gossip-answer--close)
          (message "%s no longer asks that" name))))))

(provide 'gossip-answer)
;;; gossip-answer.el ends here
