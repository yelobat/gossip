;;; gossip-status.el --- Everything on one page, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; `M-x gossip' shows one page: what needs you, sessions of Claude Code,
;; groups, people, agents, files and messages, a line for each.  Sections and lines open and close,
;; and keys act on the line with the cursor, or on those that are marked.
;; `gossipd/tui/src/page.rs' draws the same page in the terminal: the files
;; in `tests/status' keep the two alike.
;;
;;; Code:

(require 'hl-line)
(require 'gossip-ui)
(require 'gossip-talks)
(require 'gossip-sessions)

(defconst gossip-status--name "*gossip*")
(defconst gossip-status--few 10 "So many files or messages are shown at first.")
(defconst gossip-status--many 200 "So many files or messages are asked for at once.")
(defconst gossip-status--most 1000 "The daemon gives no more at once.")

(defvar gossip-status-functions nil
  "Functions that add more sections at the end of the page.
They call `gossip-status--head' and `gossip-status--put'.")

;;; What there is

(defvar gossip-status--me "" "What we are called.")
(defvar gossip-status--groups nil)
(defvar gossip-status--labels nil "Alist of the labels there are to their colours.")
(defvar gossip-status--labelled nil "Alist of addresses, and of keys of files, to their labels.")
(defvar gossip-status--files nil "What was sent and received, the newest first.")
(defvar gossip-status--files-all t "Whether there are no older ones.")
(defvar gossip-status--files-limit gossip-status--many)
(defvar gossip-status--files-asked nil "Whether they were asked for; `again' if something happened since.")
(defvar gossip-status--recent nil "Messages of all conversations, the newest first.")
(defvar gossip-status--recent-all t "Whether there are no older ones.")
(defvar gossip-status--older-asked nil)
(defvar gossip-status--said nil "Alist of addresses to the last messages with them.")
(defvar gossip-status--inside nil "Alist of keys of packages to what is in them.")
(defvar gossip-status--pictures nil "Alist of keys of files to their picture, or to why there is none.")

(defun gossip-status--forget ()
  "Forget what a daemon said."
  (gossip-sessions--forget)
  (setq gossip-status--me "" gossip-status--groups nil gossip-status--labels nil gossip-status--labelled nil
        gossip-status--files nil gossip-status--files-all t gossip-status--files-limit gossip-status--many
        gossip-status--files-asked nil gossip-status--recent nil gossip-status--recent-all t
        gossip-status--older-asked nil gossip-status--said nil gossip-status--inside nil gossip-status--pictures nil))

(defun gossip-status--fetch ()
  "Ask for all that is on the page."
  (gossip-ui--ask 'identity/get nil (lambda (me)
                                      (setq gossip-status--me (gossip-ui--line (plist-get me :display-name)))
                                      (gossip-status--draw)))
  (gossip-ui--fetch)
  (gossip-talks--fetch-trust)
  (gossip-sessions--fetch)
  (gossip-status--ask-groups)
  (gossip-ui--ask 'label/list nil #'gossip-status--set-labels #'ignore)
  (gossip-status--ask-files)
  (gossip-ui--ask 'msg/recent (list :limit gossip-status--many) #'gossip-status--set-recent #'ignore))

(defun gossip-status--ask-groups ()
  "Ask for the groups."
  (gossip-ui--ask 'group/list nil
                  (lambda (groups)
                    (setq gossip-status--groups
                          (mapcar (lambda (g) (list :name (gossip-ui--line (plist-get g :name)) :only (gossip-ui--true (plist-get g :only))
                                                    :members (append (plist-get g :members) nil)))
                                  groups))
                    (gossip-status--draw))
                  #'ignore))

(defun gossip-status--set-labels (all)
  "Take ALL as the labels there are, and what has them."
  (setq gossip-status--labels (mapcar (lambda (l) (cons (gossip-ui--line (plist-get l :name)) (plist-get l :colour)))
                                      (plist-get all :labels))
        gossip-status--labelled (cl-loop for (id names) on (plist-get all :on) by #'cddr
                                         collect (cons (substring (symbol-name id) 1) (mapcar #'gossip-ui--line names))))
  (gossip-status--draw))

(defun gossip-status--on (id)
  "The labels on somebody or on a file, by ID, with their colours."
  (let ((has (cdr (assoc id gossip-status--labelled))))
    (seq-filter (lambda (l) (member (car l) has)) gossip-status--labels)))

(defun gossip-status--group-of (id)
  "The group with ID in it."
  (seq-find (lambda (g) (member id (plist-get g :members))) gossip-status--groups))

;; Messages

(defun gossip-status--set-recent (messages)
  "Take MESSAGES as the last ones, the newest last."
  (setq gossip-status--recent (nreverse (seq-filter #'gossip-ui--shown-p messages))
        gossip-status--recent-all (< (length messages) gossip-status--many)
        gossip-status--older-asked nil)
  (gossip-status--draw))

(defun gossip-status--ask-older ()
  "Ask for messages from before the ones that are here."
  (unless (or gossip-status--older-asked (null gossip-status--recent))
    (setq gossip-status--older-asked t)
    (gossip-ui--ask 'msg/recent (list :before (gossip-ui--key (car (last gossip-status--recent))) :limit gossip-status--many)
                    (lambda (messages)
                      (setq gossip-status--older-asked nil
                            gossip-status--recent-all (< (length messages) gossip-status--many)
                            gossip-status--recent (append gossip-status--recent
                                                          (nreverse (seq-filter #'gossip-ui--shown-p messages))))
                      (gossip-status--draw))
                    (lambda (_) (setq gossip-status--older-asked nil)))))

(defun gossip-status--known-p (msg)
  "Whether MSG is among the last messages."
  (seq-find (lambda (m) (equal (gossip-ui--key m) (gossip-ui--key msg))) (seq-take gossip-status--recent gossip-status--many)))

;; Files.  They stay as the daemon lists them; what we make of that is added.

(defun gossip-status--ask-files ()
  "Ask for the files, once at a time.  After what happens meanwhile, ask again."
  (if gossip-status--files-asked (setq gossip-status--files-asked 'again)
    (setq gossip-status--files-asked t)
    (unless (gossip-ui--ask 'file/recent (list :limit gossip-status--files-limit) #'gossip-status--set-files
                            (lambda (_) (setq gossip-status--files-asked nil)))
      ;; There is nobody to ask.
      (unless (gossip--live-p) (setq gossip-status--files-asked nil)))))

(defun gossip-status--set-files (files)
  "Take FILES as what was sent and received, the newest last."
  (let ((old gossip-status--files) (again (eq gossip-status--files-asked 'again)))
    (setq gossip-status--files (nreverse (mapcar #'gossip-status--file files))
          gossip-status--files-all (or (< (length files) gossip-status--files-limit) (>= (length files) gossip-status--most))
          gossip-status--files-asked nil
          gossip-ui--offers (mapcar (lambda (f) (append (list :id (plist-get f :offer-id)) f)) (gossip-status--offers)))
    (dolist (f gossip-status--files)
      (when (gossip-status--moving-p f)
        (plist-put f :moments (plist-get (gossip-status--file-with (plist-get f :key) old) :moments))
        (gossip-status--at f (or (plist-get f :so-far) 0))))
    (gossip-ui--draw-everything)
    ;; Where a line was open before the file came, there is something to see now.
    (when-let* ((buffer (get-buffer gossip-status--name)))
      (with-current-buffer buffer
        (dolist (f gossip-status--files)
          (let ((key (plist-get f :key)))
            (when (and (gossip-status--open-p (concat "f:" key)) (gossip-status--place-of f)
                       (not (gossip-status--place-of (gossip-status--file-with key old))))
              (gossip-status--look-at key))))))
    (when again (gossip-status--ask-files))))

(defun gossip-status--file (f)
  "F with its `:name' and `:is', a word for what it is."
  (let* ((body (gossip-ui--line (plist-get f :body)))
         ;; Folders say in their name how many files they have.
         (count (string-match " (\\([^()]* files?\\))\\'" body)))
    (append (list :name (if count (substring body 0 count) body)
                  :is (cond (count (concat "folder, " (match-string 1 body)))
                            ((gossip-ui--true (plist-get f :package)) "package")
                            (t "file"))
                  :paths (append (plist-get f :paths) nil)
                  :left-out (append (plist-get f :left-out) nil))
            f)))

(defun gossip-status--file-with (key &optional files)
  "The file with KEY, among FILES or all."
  (seq-find (lambda (f) (equal (plist-get f :key) key)) (or files gossip-status--files)))

(defun gossip-status--state-p (f &rest states)
  "Whether the file F is in one of STATES."
  (member (plist-get f :state) states))

(defun gossip-status--moving-p (f)
  "Whether bytes of F are on their way now."
  (gossip-status--state-p f "sending" "arriving"))

(defun gossip-status--under-way-p (f)
  "Whether something is still to happen to F, other than an answer."
  (gossip-status--state-p f "sending" "arriving" "preparing" "waiting" "paused" "saving" "coming"))

(defun gossip-status--ours-to-stop-p (f)
  "Whether F can still be held back here."
  (and (gossip-ui--true (plist-get f :mine))
       (not (gossip-status--state-p f "done" "failed" "stopped" "declined" "missing"))))

(defun gossip-status--offers ()
  "Files that wait for an answer, the oldest first."
  (reverse (seq-filter (lambda (f) (gossip-status--state-p f "asked")) gossip-status--files)))

(defun gossip-status--place-of (f)
  "Where F is on this computer, or nil."
  (and (not (gossip-ui--true (plist-get f :gone))) (car (plist-get f :paths))))

(defun gossip-status--other (f)
  "Whom F goes to, or comes from."
  (if (gossip-ui--true (plist-get f :mine)) (gossip-ui--to f) (gossip-ui--from f)))

(defun gossip-status--at (f so-far)
  "Note that SO-FAR bytes of F are there now."
  (let ((now (float-time)) (moments (plist-get f :moments)))
    (plist-put f :so-far so-far)
    (when (or (null moments) (> (- now (caar moments)) 0.24))
      (plist-put f :moments (cons (cons now so-far) (seq-take moments 44))))))

(defun gossip-status--speed (f)
  "Bytes of F in a second, over the last few; or nil."
  (when-let* ((moments (plist-get f :moments))
              (now (float-time))
              (first (car (last (seq-filter (lambda (m) (< (- now (car m)) 4)) moments))))
              (time (- (caar moments) (car first)))
              ((> time 0.4))
              (speed (truncate (max 0 (- (cdar moments) (cdr first))) time))
              ((> speed 0)))
    speed))

(defun gossip-status--moved (method params)
  "Whether PARAMS of the notification METHOD are all there is to know of a file."
  (let ((f (pcase method
             ('transfer/update (seq-find (lambda (f) (equal (plist-get f :transfer-id) (plist-get params :id))) gossip-status--files))
             ('transfer/arriving (gossip-status--file-with (plist-get params :key))))))
    (when (and f (not (gossip-status--state-p params "done" "failed" "stopped" "declined" "missing")))
      (gossip-status--at f (or (plist-get params :sent) (plist-get params :so-far) 0))
      (when (plist-get params :size) (plist-put f :size (plist-get params :size)))
      (plist-put f :state (plist-get params :state))
      t)))

(defun gossip-status--hear (method params)
  "Take note of the notification METHOD with PARAMS; others do more about it."
  (let ((name (symbol-name method)))
    (pcase method
      ('group/changed (gossip-status--ask-groups))
      ('label/changed (gossip-status--set-labels params))
      ((or 'msg/received 'msg/sent)
       (when (and (gossip-ui--shown-p params) (not (gossip-status--known-p params)))
         (push (gossip-ui--just-sent params) gossip-status--recent)))
      ('msg/delivered
       (when-let* ((msg (gossip-status--known-p (append params (list :id (plist-get params :msg-id))))))
         (plist-put msg :delivered t)))
      ('file/answered
       (dolist (f gossip-status--files)
         (when (and (gossip-status--state-p f "asked") (equal (plist-get f :offer-id) (plist-get params :id)))
           (plist-put f :state "saving")))))
    (when (or (string-match-p "\\`\\(?:file\\|transfer\\)/" name)
              (and (string-prefix-p "msg/" name) (equal (plist-get params :kind) "file")))
      (unless (or (memq method '(file/packing transfer/progress)) (gossip-status--moved method params))
        (gossip-status--ask-files)))
    (gossip-status--draw-soon))
  nil)

(add-hook 'gossip-notification-functions #'gossip-status--hear)

;;; What is shown of it

(defvar-local gossip-status--only nil
  "Only what has to do with this is shown: (KIND . WHAT), or nil for everything.
KIND is `label', `group', `person' or `words'.")
(defvar-local gossip-status--found nil "Messages with the words that were searched for, the newest first.")
(defvar-local gossip-status--fold nil "Alist of what was opened or closed by hand to whether it is open.")
(defvar-local gossip-status--shown nil "Alist of sections to how many of theirs are shown.")
(defvar-local gossip-status--marked nil "What is marked.")
(defvar-local gossip-status--fell 0 "When the cursor went to another line because its own was gone.")
(defvar-local gossip-status--lost nil "Whether all that was marked is gone, and whoever marked it wasn't told.")
(defvar-local gossip-status--whole nil "How the page was before only some of it was shown.")
(defvar-local gossip-status--drawn nil "The lines that are there now.")
(defvar-local gossip-status--starts nil "Hash table of what is there to (START . LINES).")

(defun gossip-status--open-p (id)
  "Whether what has ID is open."
  (if-let* ((by-hand (assoc id gossip-status--fold))) (cdr by-hand)
    (and (string-match-p "\\`[sg]:" id)
         (or gossip-status--only (not (member id '("s:files" "s:messages"))))
         t)))

(defun gossip-status--keeps (id)
  "Whether whoever has the address ID is shown."
  (seq-some (lambda (who)
              (pcase gossip-status--only
                ('nil t)
                (`(label . ,label) (assoc label (gossip-status--on who)))
                (`(group . ,name) (seq-some (lambda (g) (and (equal (plist-get g :name) name) (member who (plist-get g :members))))
                                            gossip-status--groups))
                (`(person . ,person) (equal who person))
                (`(words . ,words)
                 (when-let* ((p (gossip-ui--person who)))
                   (string-search (downcase words) (downcase (gossip-ui--full-name p)))))))
            (list id (gossip-ui--account id))))

(defun gossip-status--keeps-file (f)
  "Whether the file F is shown."
  (pcase gossip-status--only
    ('nil t)
    (`(words . ,words) (string-search (downcase words) (downcase (plist-get f :name))))
    (`(label . ,(and label (guard (assoc label (gossip-status--on (plist-get f :key)))))) t)
    (_ (or (gossip-status--keeps (gossip-ui--from f)) (gossip-status--keeps (gossip-ui--to f))))))

(defun gossip-status--keeps-session (s)
  "Whether the session S is shown.
One that is over is not, unless something for it was written and not sent."
  (and (or (gossip-sessions--here-p s) (gossip-sessions--written-p s))
       (or (null gossip-status--only)
           (when-let* ((agent (plist-get s :agent))) (gossip-status--keeps agent))
           (and (eq (car gossip-status--only) 'words)
                (seq-some (lambda (key) (string-search (downcase (cdr gossip-status--only)) (downcase (gossip-ui--line (plist-get s key)))))
                          '(:name :folder :last))))))

(defun gossip-status--messages ()
  "The messages that are shown, the newest first."
  (if (eq (car gossip-status--only) 'words) gossip-status--found
    (seq-filter (lambda (m)
                  (and (not (equal (plist-get m :kind) "file"))
                       (or (null gossip-status--only)
                           (gossip-status--keeps (gossip-ui--from m)) (gossip-status--keeps (gossip-ui--to m)))))
                gossip-status--recent)))

(defun gossip-status--message-with (key)
  "The message with KEY."
  (seq-find (lambda (m) (equal (gossip-ui--key m) key)) (append gossip-status--found gossip-status--recent)))

(defun gossip-status--with (id most)
  "At most MOST messages from or to ID, the newest first."
  (let (keys)
    (seq-take (seq-filter (lambda (m) (unless (member (gossip-ui--key m) keys) (push (gossip-ui--key m) keys)))
                          (seq-sort-by #'gossip-ui--ts #'>
                                       (mapcan (lambda (list)
                                                 (seq-take (seq-filter (lambda (m) (or (equal (gossip-ui--from m) id) (equal (gossip-ui--to m) id)))
                                                                       list)
                                                           most))
                                               (list gossip-status--recent (cdr (assoc id gossip-status--said))))))
              most)))

;;; The page, as lines

(cl-defstruct (gossip-status--line (:constructor gossip-status--line-make))
  id       ; the same for all lines of one thing, as long as it is about that
  section
  on       ; what keys act on, or nil: (person . ID), (session . ID), (file . KEY), (message . KEY),
                                        ; (section . ID), (more . SECTION), (visit FUNCTION ARGUMENT)
  open     ; `open' or `closed', if it can be
  cells)   ; (COLUMN TEXT FACE [DISPLAY]), from left to right

(defvar gossip-status--out)
(defvar gossip-status--section)
(defvar gossip-status--width)

(defun gossip-status--clip (s width)
  "S, or as much of it as fits in WIDTH columns."
  (cond ((<= (string-width s) width) s)
        ((< width 1) "")
        (t (truncate-string-to-width s width nil nil "…"))))

(defun gossip-status--clip-start (s width)
  "S, or as much of its end as fits in WIDTH columns.
Folders are told apart by their end."
  (if (<= (string-width s) width) s
    (while (>= (string-width s) width) (setq s (substring s 1)))
    (concat "…" s)))

(defun gossip-status--cells (x parts)
  "Put PARTS beside each other, from the column X on.
Each is one of
  (run TEXT FACE)          as far as there is room; two columns stay free
  (col WIDTH TEXT FACE)    in so many columns, two of which stay free
  (right WIDTH TEXT FACE)  the same, at their right end
  (last TEXT FACE)         at the end of the line; the rest stays before it
  (at COLUMN)              go on there
  (show IMAGE)
or nil."
  (let ((end (1- gossip-status--width)) cells)
    (cl-flet ((run (s face)
                (let ((s (gossip-status--clip s (- end x))))
                  (unless (string-empty-p s)
                    (push (list x s face) cells)
                    (setq x (+ x (string-width s) 2))))))
      (dolist (part parts)
        (pcase part
          (`(run ,s ,face) (run s face))
          (`(col ,width ,s ,face)
           (let ((next (+ x width))) (run (gossip-status--clip s (- width 2)) face) (setq x next)))
          (`(right ,width ,s ,face)
           (let ((next (+ x width))) (setq x (+ x (max 0 (- width 2 (string-width s))))) (run s face) (setq x next)))
          (`(last ,s ,face)
           (let ((w (string-width s)))
             (when (and (> w 0) (< (+ x w) end))
               (push (list (- end w) s face) cells)
               (setq end (- end w 2)))))
          (`(at ,column) (setq x column))
          (`(show ,image) (push (list x " " nil image) cells)))))
    (sort cells (lambda (a b) (< (car a) (car b))))))

(defun gossip-status--put (id on open x &rest parts)
  "Add a line about ID, for keys to act ON, that is OPEN or not.
For X and PARTS see `gossip-status--cells'."
  (push (gossip-status--line-make :id id :section gossip-status--section :on on :open open
                                  :cells (append (and open (member id gossip-status--marked) '((0 "*" gossip-accent-face)))
                                                 (gossip-status--cells x parts)))
        gossip-status--out))

(defun gossip-status--more (x &rest parts)
  "Add another line of what is open, with PARTS from X on."
  (let ((above (car gossip-status--out)))
    (apply #'gossip-status--put (gossip-status--line-id above) (gossip-status--line-on above) nil x parts)))

(defun gossip-status--fact (name text &optional face)
  "Add a line that says of what is open that its NAME is TEXT."
  (unless (string-empty-p text)
    (gossip-status--more 4 `(col 10 ,name gossip-dim-face) `(run ,text ,face))))

(defun gossip-status--head (id title count &optional also)
  "Add the heading of the section ID: TITLE, COUNT and ALSO.
Return whether it is open."
  (let* ((open (gossip-status--open-p id)) (above (car gossip-status--out)))
    ;; Closed ones stay together.
    (when (or open (not (eq (gossip-status--line-open above) 'closed)) (not (eq (car (gossip-status--line-on above)) 'section)))
      (gossip-status--put nil nil nil 0))
    (setq gossip-status--section id)
    (gossip-status--put id (cons 'section id) (if open 'open 'closed) 0
                        `(run ,(if open "▾" "▸") gossip-dim-face) '(at 2) `(run ,title gossip-title-face)
                        `(at ,(+ 3 (string-width title))) `(run ,(format "(%s)" count) gossip-dim-face)
                        `(run ,(or also "") gossip-dim-face))
    open))

(defun gossip-status--page ()
  "Everything, as lines."
  (let ((gossip-status--out nil) (gossip-status--section nil) (gossip-status--width (gossip-ui--width)) (loose nil))
    (gossip-status--top)
    (gossip-status--needs)
    (gossip-status--sessions)
    (dolist (g gossip-status--groups)
      (gossip-status--people (concat "g:" (plist-get g :name)) (plist-get g :name)
                             (delq nil (mapcar #'gossip-ui--person (plist-get g :members)))
                             (and (plist-get g :only) "its agents talk only to each other and to you")))
    (setq loose (seq-remove (lambda (p) (gossip-status--group-of (plist-get p :id))) gossip-ui--people))
    (gossip-status--people "s:people" "People" (seq-filter #'gossip-ui--human-p loose))
    ;; Those that run in a session are on its line.
    (gossip-status--people "s:agents" "Agents"
                           (seq-filter (lambda (p) (and (gossip-ui--agent-p p)
                                                        (not (seq-find (lambda (s) (equal (plist-get s :agent) (plist-get p :id)))
                                                                       gossip-sessions--all))))
                                       loose))
    (gossip-status--file-lines "s:transfers" "Transfers" (seq-filter #'gossip-status--under-way-p gossip-status--files))
    (gossip-status--file-lines "s:files" "Files" (gossip-status--settled))
    (gossip-status--message-lines)
    (run-hooks 'gossip-status-functions)
    (nreverse gossip-status--out)))

(defun gossip-status--settled ()
  "Files with which nothing is to happen any more."
  (seq-remove (lambda (f) (or (gossip-status--under-way-p f) (gossip-status--state-p f "asked"))) gossip-status--files))

(defun gossip-status--top ()
  "Add who we are, who is there, and what is shown."
  (let* ((there (seq-filter (lambda (p) (and (gossip-ui--human-p p) (gossip-ui--true (plist-get p :online)))) gossip-ui--people))
         (relayed (seq-count (lambda (p) (equal (plist-get p :path) "relay")) there))
         (direct (- (length there) relayed))
         (live (gossip--live-p)))
    (gossip-status--put nil nil nil 0 '(col 10 "Account" gossip-dim-face) `(run ,(format "%s, on this computer" gossip-status--me) nil))
    (gossip-status--put nil nil nil 0 '(col 10 "Network" gossip-dim-face)
                        `(run ,(cond ((not live) "not connected to gossipd: g connects again")
                                     ((null there) "nobody is online")
                                     ((zerop relayed) (format "%d online, direct" direct))
                                     ((zerop direct) (format "%d online, through a relay" relayed))
                                     (t (format "%d online: %d direct, %d through a relay" (length there) direct relayed)))
                              ,(unless live 'gossip-warn-face)))
    (when gossip-status--only
      (pcase-let* ((`(,kind . ,what) gossip-status--only))
        (gossip-status--put nil nil nil 0 '(col 10 "Showing" gossip-dim-face)
                            `(run ,(pcase kind
                                     ('person (gossip-ui--called what what))
                                     ((or 'label 'group) (format "%s %s" kind what))
                                     (_ (format "what has \"%s\" in it" what)))
                                  ,(if (eq kind 'label) (gossip-status--label-face what) 'bold))
                            '(run "/ shows everything again" gossip-dim-face))))
    (when (and live gossip-ui--listed (null gossip-ui--people))
      (gossip-status--put nil nil nil 0)
      (gossip-status--put nil nil nil 0
                          '(run "Nobody is here yet. Press c to get your ticket, add somebody, or let an agent in." nil)))))

(defun gossip-status--label-face (name)
  "The face of the label NAME."
  (gossip-ui--colour-face (cdr (assoc name gossip-status--labels))))

(defun gossip-status--names-width () "How wide names are." (if (>= gossip-status--width 100) 22 16))

(defun gossip-status--needs ()
  "Add what needs the user."
  (let ((offers (seq-filter #'gossip-status--keeps-file (gossip-status--offers)))
        (asking (seq-filter (lambda (s) (and (plist-get s :ask) (gossip-status--keeps-session s))) gossip-sessions--all))
        (new (seq-filter (lambda (p) (and (> (or (plist-get p :unread) 0) 0) (gossip-status--keeps (plist-get p :id)))) gossip-ui--people)))
    (when (gossip-status--head "s:needs" "Needs you" (+ (length asking) (length offers) (length new)))
      (dolist (s asking)
        (let* ((id (concat "a:" (plist-get s :id))) (open (gossip-status--open-p id)))
          (gossip-status--put id (cons 'session (plist-get s :id)) (if open 'open 'closed) 2
                              `(last ,(gossip-ui--when (gossip-ui--ts s)) gossip-dim-face)
                              `(col ,(gossip-status--names-width) ,(gossip-ui--line (plist-get s :name)) nil)
                              '(col 16 "asks" gossip-accent-face)
                              `(run ,(gossip-sessions--asks s) nil))
          (when open (gossip-status--asks s))))
      (dolist (f offers)
        (let ((to (gossip-ui--to f)))
          (gossip-status--file-line
           f 2 `(last ,(gossip-ui--when (gossip-ui--ts f)) gossip-dim-face)
           `(col ,(gossip-status--names-width) ,(gossip-ui--called (gossip-ui--from f) (plist-get f :from-name)) nil)
           '(col 16 "offers a file" gossip-accent-face)
           `(run ,(format "%s, %s%s" (plist-get f :name) (gossip-ui--size (plist-get f :size))
                          (if (equal to gossip--node-id) "" (format ", for %s" (gossip-ui--called to (or (plist-get f :to-name) to)))))
                 nil))))
      (dolist (p new)
        (let* ((id (plist-get p :id)) (last (plist-get p :last)) (open (gossip-status--open-p (concat "n:" id))))
          (gossip-status--put (concat "n:" id) (cons 'person id) (if open 'open 'closed) 2
                              `(last ,(if last (gossip-ui--when (gossip-ui--ts last)) "") gossip-dim-face)
                              `(col ,(gossip-status--names-width) ,(gossip-ui--name p) nil)
                              `(col 16 ,(format "%d new" (plist-get p :unread)) gossip-accent-face)
                              `(run ,(if last (gossip-ui--said (plist-get last :kind) (plist-get last :body)) "") nil))
          (when open (gossip-status--last-said id)))))))

;; Sessions of Claude Code

(defun gossip-status--sessions ()
  "Add the sessions."
  (let ((list (seq-filter #'gossip-status--keeps-session gossip-sessions--all)))
    (when (and list (gossip-status--head "s:sessions" "Sessions" (length list)))
      (dolist (s list)
        (let* ((id (concat "c:" (plist-get s :id))) (open (gossip-status--open-p id)) (state (plist-get s :state)))
          (gossip-status--put id (cons 'session (plist-get s :id)) (if open 'open 'closed) 2
                              `(last ,(gossip-ui--when (gossip-ui--ts s)) gossip-dim-face)
                              `(col ,(gossip-status--names-width) ,(gossip-ui--line (plist-get s :name)) nil)
                              (when (>= gossip-status--width 80)
                                (let ((wide (if (>= gossip-status--width 100) 29 21)))
                                  `(col ,wide ,(gossip-status--clip-start (gossip-status--works-in s) (- wide 2)) gossip-dim-face)))
                              `(col 9 ,state ,(cond ((plist-get s :ask) 'gossip-accent-face) ((equal state "idle") 'gossip-dim-face)))
                              (when-let* ((windows (plist-get s :windows))) `(run ,(format "%d windows" windows) nil))
                              `(run ,(gossip-ui--line (plist-get s :last)) gossip-dim-face))
          (when open (gossip-status--session s)))))))

(defun gossip-status--works-in (s)
  "Where S works."
  (abbreviate-file-name (gossip-ui--line (plist-get s :folder))))

(defun gossip-status--session (s)
  "Add what is known of S, which is open."
  (gossip-status--fact "Folder" (gossip-status--works-in s))
  (when-let* ((windows (plist-get s :windows)))
    (gossip-status--fact "Windows" (format "This is the newest of %d. Close the others in their terminals" windows)))
  (when-let* ((agent (gossip-ui--person (plist-get s :agent))) (missed (or (gossip-ui--missed agent) 0)))
    (gossip-status--fact "Agent" (format "%s, %s%s" (gossip-ui--name agent) (gossip-ui--state agent)
                                         (if (> missed 0) (format ", %d messages it hasn't read" missed) "")))
    (gossip-status--label-fact (plist-get s :agent)))
  (gossip-status--asks s)
  (when (plist-get s :seen)
    (let* ((writing (or (plist-get s :writing) ""))
           (waiting (mapcar (lambda (w) (list :who "you" :text w :ts 0 :waits t)) (reverse (plist-get s :waiting))))
           (rows (seq-take (append waiting (unless (string-empty-p writing) (list (list :who "claude" :text writing :ts 0))) (plist-get s :rows)) 5)))
      (when rows (gossip-status--more 0))
      (dolist (r (nreverse rows))
        (let* ((tool (and (equal (plist-get r :who) "tool") (gossip-ui--line (plist-get r :tool)))) (face (and tool 'gossip-dim-face))
               (ts (gossip-ui--ts r)))
          (gossip-status--more 4 (cond ((plist-get r :waits) '(last "waiting" gossip-dim-face))
                                     ((gossip-ui--true (plist-get r :failed)) '(last "failed" gossip-warn-face)))
                               `(col 8 ,(if (> ts 0) (gossip-status--day-or-time ts) "") gossip-dim-face)
                               `(col ,(if (>= gossip-status--width 100) 18 14)
                                     ,(or tool (pcase (plist-get r :who) ("claude" (gossip-ui--line (plist-get s :name))) ("note" "") (who who))) ,face)
                               `(run ,(gossip-ui--line (plist-get r :text)) ,face)))))
    (gossip-status--more 4 '(run "Enter shows the session" gossip-dim-face))))

(defun gossip-status--asks (s)
  "Add what S wants to do and waits with, if it does."
  (when-let* ((asks (gossip-sessions--asks s)))
    (gossip-status--fact "Asks" asks 'gossip-accent-face)
    (let* ((lines (gossip-status--wrap (gossip-ui--text (or (plist-get (plist-get s :ask) :input) "")) (- gossip-status--width 15)))
           (left (- (length lines) gossip-status--few)))
      (dolist (l (seq-take lines gossip-status--few)) (gossip-status--fact "" (string-replace "\t" "    " l)))
      (when (> left 0) (gossip-status--fact "" (format "and %d more lines" left) 'gossip-dim-face)))
    (let ((more (or (plist-get (plist-get s :ask) :more) 0)))
      (when (> more 0) (gossip-status--fact "" (format "and %d more after this" more) 'gossip-dim-face)))
    (gossip-status--fact "" (if (plist-get (plist-get s :ask) :id) "a answers it, d refuses" "Answer it in the terminal") 'gossip-dim-face)))

(defun gossip-status--people (id title people &optional also)
  "Add the section ID: TITLE, PEOPLE as far as they are shown, and ALSO."
  (setq people (seq-filter (lambda (p) (gossip-status--keeps (plist-get p :id))) people))
  (when (and people (gossip-status--head id title (length people) also))
    (dolist (p (seq-sort-by (lambda (p) (concat (if (gossip-ui--own-p p) "0" "1") (downcase (gossip-ui--name p)))) #'string< people))
      (let* ((id (plist-get p :id)) (open (gossip-status--open-p (concat "p:" id)))
             (face (unless (gossip-ui--true (plist-get p :online)) 'gossip-dim-face))
             (state (gossip-ui--state p)) (last (gossip-status--heard p))
             (missed (and (gossip-ui--own-p p) (gossip-ui--missed p)))
             (some (lambda (n what face) (when (> (or n 0) 0) `(run ,(format "%d %s" n what) ,face)))))
        (gossip-status--put (concat "p:" id) (cons 'person id) (if open 'open 'closed) 2
                            `(last ,(if last (gossip-ui--when (car last)) "") gossip-dim-face)
                            `(col ,(gossip-status--names-width) ,(gossip-ui--name p) ,face)
                            (when (>= gossip-status--width 80)
                              `(col 8 ,(if (gossip-ui--agent-p p) "agent" "person") gossip-dim-face))
                            `(col 21 ,state ,(if (equal state "waits for you") 'gossip-accent-face face))
                            (funcall some (plist-get p :unread) "new" 'gossip-accent-face)
                            (funcall some missed "it hasn't read" (if (gossip-ui--deaf-p p) 'gossip-warn-face 'gossip-dim-face))
                            (funcall some (plist-get p :undelivered) "not sent yet" 'gossip-dim-face)
                            `(run ,(or (cdr last) "") gossip-dim-face))
        (when open (gossip-status--about p))))))

(defun gossip-status--heard (person)
  "The last that PERSON said or was told, by anyone, as (WHEN . WORDS); or nil."
  (let* ((id (plist-get person :id)) (last (plist-get person :last))
         (words (lambda (m) (gossip-ui--said (plist-get m :kind) (plist-get m :body))))
         (all (and last (list (cons (gossip-ui--ts last) (concat (if (gossip-ui--true (plist-get last :mine)) "you: " "") (funcall words last)))))))
    (dolist (talk gossip-talks--all)
      (when (string-search "|" (plist-get talk :id))
        (let* ((ours (gossip-talks--address (plist-get talk :as))) (with (plist-get talk :with)) (last (plist-get talk :last)))
          (when (member id (list ours with))
            (let ((other (if (equal id ours) (gossip-talks--other-called talk) (gossip-talks--agent-called (plist-get talk :as)))))
              (push (cons (gossip-ui--ts last)
                          (format (if (equal (gossip-ui--from last) id) "to %s: %s" "%s: %s") other (funcall words last)))
                    all))))))
    (car (seq-sort-by #'car #'> all))))

(defun gossip-status--label-fact (id)
  "Add the labels on ID, if it has any."
  (when-let* ((has (gossip-status--on id)))
    (apply #'gossip-status--more 4 '(col 10 "Labels" gossip-dim-face)
           (mapcar (lambda (l) `(run ,(car l) ,(gossip-status--label-face (car l)))) has))))

(defun gossip-status--about (p)
  "Add what is known of P, who is open."
  (let* ((id (plist-get p :id)) (agent (gossip-ui--agent-p p)) (own (gossip-ui--own-p p)) (online (gossip-ui--true (plist-get p :online)))
         (say (lambda (key) (gossip-ui--line (plist-get p key)))))
    (gossip-status--fact "Account" (cond ((not agent) id)
                                         (own "yours, on this computer")
                                         (t (let ((account (gossip-ui--account id))) (format "of %s" (gossip-ui--called account account))))))
    (when (plist-get p :real) (gossip-status--fact "Name" (funcall say :real)))
    (if (not agent)
        (gossip-status--fact "Files" (concat (pcase (plist-get p :files)
                                               ("accept" "saved without asking")
                                               ("reject" "not accepted, and they aren't told")
                                               ("ask" "you are asked about each")
                                               (_ "as for everyone"))
                                             (if (gossip-ui--true (plist-get p :unpacks)) "; packages are unpacked" "")))
      (gossip-status--fact "Does" (funcall say :about))
      (let ((folder (funcall say :folder)) (since (plist-get p :since)) (sessions (or (plist-get p :sessions) 0)))
        (gossip-status--fact "Runs" (string-trim-left
                                     (concat (funcall say :program)
                                             (if (string-empty-p folder) "" (concat " in " (abbreviate-file-name folder)))
                                             (if (and online (numberp since)) (concat ", since " (gossip-ui--when since)) "")
                                             (if (> sessions 1) (format ", %d sessions" sessions) ""))
                                     "[, ]+")))
      (when (gossip-ui--deaf-p p)
        (gossip-status--fact "Listens" "no: it sees messages the next time you use it. c, then w, changes that" 'gossip-warn-face)))
    (let ((name "Trust"))
      (dolist (trust (gossip-talks--trusted id))
        (gossip-status--fact name trust)
        (setq name "")))
    (gossip-status--label-fact id)
    (gossip-status--last-said id)))

(defun gossip-status--last-said (id)
  "Add what was said last, from or to ID."
  (when-let* ((said (gossip-status--with id 6)))
    (gossip-status--more 0)
    (dolist (m (seq-take said 5))
      (apply #'gossip-status--more 4 (gossip-status--message m)))
    (when (nth 5 said)
      (gossip-status--more 4 '(run "Enter shows the conversation" gossip-dim-face)))))

(defun gossip-status--you (id name)
  "What whoever has the address ID and NAME is called in a line."
  (if (equal id gossip--node-id) "you" (gossip-ui--called id (or name id))))

(defun gossip-status--day-or-time (ts)
  "TS as a day or a time, never wide: of an earlier year only that year."
  (let ((when (gossip-ui--when ts)))
    (if (string-match " \\([0-9]\\{4\\}\\)\\'" when) (match-string 1 when) when)))

(defun gossip-status--message (m)
  "The message M as parts of a line."
  (let ((fate (gossip-ui--fate m)))
    `((last ,(or (car fate) "") ,(nth 2 fate))
      (col 8 ,(gossip-status--day-or-time (gossip-ui--ts m)) gossip-dim-face)
      (col ,(if (>= gossip-status--width 100) 18 14) ,(gossip-status--you (gossip-ui--from m) (plist-get m :from-name)) nil)
      ,(when (>= gossip-status--width 80)
         `(col 19 ,(concat "to " (gossip-status--you (gossip-ui--to m) (plist-get m :to-name))) gossip-dim-face))
      (run ,(gossip-ui--said (plist-get m :kind) (plist-get m :body)) nil))))

(defun gossip-status--date (msg)
  "When MSG was sent, in full."
  (format-time-string "%-d %b %Y, %H:%M" (gossip-ui--ts msg)))

(defun gossip-status--message-lines ()
  "Add the messages."
  (let* ((list (gossip-status--messages)) (few (gossip-status--so-many "s:messages"))
         (words (eq (car gossip-status--only) 'words)) (all (or gossip-status--recent-all words))
         (more (if words (>= (length list) gossip-status--most) (not all))))
    ;; What is left out while there may be older ones would seem not to exist.
    (when (and (or list (not all)) (gossip-status--head "s:messages" "Messages" (format "%d%s" (length list) (if more "+" ""))))
      (dolist (m (seq-take list few))
        (let* ((key (gossip-ui--key m)) (id (concat "m:" key)) (open (gossip-status--open-p id)) (kind (or (plist-get m :kind) "chat")))
          (apply #'gossip-status--put id (cons 'message key) (if open 'open 'closed) 2 (gossip-status--message m))
          (when open
            (dolist (l (gossip-status--wrap (if (equal kind "chat") (gossip-ui--text (plist-get m :body)) (gossip-ui--said kind (plist-get m :body)))
                                            (- gossip-status--width 5)))
              (gossip-status--more 4 `(run ,(string-replace "\t" "    " l) nil)))
            (let ((fate (nth 1 (gossip-ui--fate m))))
              (gossip-status--more 4 `(run ,(concat (gossip-status--date m) (if fate ", " "") fate) gossip-dim-face))))))
      (gossip-status--rest (- (length list) few) all))))

(defun gossip-status--wrap (text width)
  "The rows of TEXT, WIDTH wide.  Indentation and empty lines stay, as in code."
  (let ((width (max 1 width)))
    (mapcan (lambda (line)
              (let (rows)
                (while (> (string-width line) width)
                  (let* ((fits (max 1 (length (truncate-string-to-width line width))))
                         (space (cl-position ?\s line :from-end t :end (min (1+ fits) (length line))))
                         ;; Not at the indentation.
                         (cut (if (and space (string-match-p "[^ ]" (substring line 0 space))) space fits)))
                    (push (string-trim-right (substring line 0 cut)) rows)
                    (setq line (string-remove-prefix " " (substring line cut)))))
                (nreverse (cons (string-trim-right line) rows))))
            (split-string text "\n"))))

(defun gossip-status--so-many (section)
  "How many of SECTION are shown."
  (or (cdr (assoc section gossip-status--shown)) gossip-status--few))

(defun gossip-status--rest (left all)
  "Say how many are LEFT, and whether that is ALL."
  (when (or (> left 0) (not all))
    (gossip-status--put (concat "+:" gossip-status--section) (cons 'more gossip-status--section) nil 2
                        `(run ,(concat "+ " (if (> left 0) (format "%d " left) "") "older" (if (and (> left 0) (not all)) ", and more" ""))
                              gossip-dim-face))))

;; Files

(defun gossip-status--file-lines (id title files)
  "Add the section ID: TITLE, and FILES as far as they are shown."
  (let* ((moving (equal id "s:transfers")) (all (or moving gossip-status--files-all)) (wide (>= gossip-status--width 80))
         (files (seq-filter #'gossip-status--keeps-file files)) (few (if moving (length files) (gossip-status--so-many id))))
    (when (and (or files (not all)) (gossip-status--head id title (format "%d%s" (length files) (if all "" "+"))))
      (dolist (f (seq-take files few))
        (let* ((has (gossip-status--on (plist-get f :key))) (label (or (caar has) "")) (size (or (plist-get f :size) 0)))
          (gossip-status--file-line
           f 2 (unless moving `(last ,(gossip-ui--when (gossip-ui--ts f)) gossip-dim-face))
           `(col ,(if (>= gossip-status--width 100) 28 24) ,(plist-get f :name) nil)
           (when (and wide (not moving))
             `(col 14 ,(if (cdr has) (format "%s +%d" (gossip-status--clip label 10) (length (cdr has))) label)
                   ,(and has (gossip-status--label-face label))))
           (when wide
             `(col 23 ,(format "%s to %s" (gossip-status--you (gossip-ui--from f) (plist-get f :from-name))
                               (gossip-status--you (gossip-ui--to f) (plist-get f :to-name)))
                   gossip-dim-face))
           `(right 10 ,(if (> size 0) (gossip-ui--size size) "") gossip-dim-face)
           (when moving
             (let ((so-far (or (plist-get f :so-far) 0)))
               `(right 6 ,(if (and (> size 0) (or (gossip-status--moving-p f) (and (gossip-status--state-p f "waiting" "paused") (> so-far 0))))
                              (format "%d%%" (/ (* 100 (min so-far size)) size))
                            "")
                       nil)))
           `(run ,(gossip-status--fared f) ,(if (gossip-status--state-p f "failed" "missing") 'gossip-warn-face 'gossip-dim-face)))))
      (gossip-status--rest (- (length files) few) all))))

(defun gossip-status--fared (f)
  "How far F is, or what became of it."
  (let* ((state (plist-get f :state)) (mine (gossip-ui--true (plist-get f :mine))) (error (gossip-ui--line (plist-get f :error)))
         (with (gossip-ui--account (gossip-status--other f))) (person (gossip-ui--person with)) (there (gossip-ui--true (plist-get person :online)))
         (name (gossip-ui--called with with)) (so-far (or (plist-get f :so-far) 0)) (left-out (length (plist-get f :left-out)))
         (path (car (plist-get f :paths)))
         (place (if path (gossip-ui--line (abbreviate-file-name (directory-file-name (or (file-name-directory path) "")))) ""))
         (unpacked (or (gossip-ui--true (plist-get f :unpacked)) (equal (plist-get f :there) "unpacked"))))
    (pcase state
      ((or "sending" "arriving")
       (if-let* ((speed (gossip-status--speed f)))
           (format "%s/s, %s left" (gossip-ui--size speed) (gossip-status--left (/ (max 0 (- (plist-get f :size) so-far)) speed)))
         ""))
      ("waiting" (cond ((and (not there) (> so-far 0)) (format "goes on when %s is online" name))
                       ((and there (not mine)) (format "waits for %s" name))
                       ((gossip-ui--outdated (gossip-ui--from f) (gossip-ui--to f)) (format "starts when %s has updated gossip" name))
                       (there "next")
                       (t (format "starts when %s is online" name))))
      ("asked" "waits for your answer")
      ("coming" "on its way to you")
      ("here" (cond ((gossip-ui--true (plist-get f :gone)) (format "not in %s any more" place))
                    ((and unpacked (> left-out 0)) (format "unpacked in %s, %d left out" place left-out))
                    (unpacked (format "unpacked in %s" place))
                    (t (format "saved in %s" place))))
      ("missing" "not saved")
      ("done" (if unpacked "delivered and unpacked" "delivered"))
      ("failed" (if (member error '("stopped" "declined")) error (format "not sent: %s" error)))
      (_ (gossip-ui--line state)))))

(defun gossip-status--left (s)
  "S seconds in words."
  (cond ((< s 60) (format "%d s" (max s 1)))
        ((< s 3600) (format "%d min %d s" (/ s 60) (mod s 60)))
        (t (format "%d h %d min" (/ s 3600) (mod (/ s 60) 60)))))

(defun gossip-status--file-line (f x &rest parts)
  "Add a line about F with PARTS from X on, and what is known of it if it is open."
  (let* ((key (plist-get f :key)) (id (concat "f:" key)) (open (gossip-status--open-p id)))
    (apply #'gossip-status--put id (cons 'file key) (if open 'open 'closed) x parts)
    (when open
      (gossip-status--fact "From" (gossip-status--you (gossip-ui--from f) (plist-get f :from-name)))
      (gossip-status--fact "To" (gossip-status--you (gossip-ui--to f) (plist-get f :to-name)))
      (gossip-status--fact "Sent" (gossip-status--date f))
      (gossip-status--fact "Size" (concat (if (> (or (plist-get f :size) 0) 0) (gossip-ui--size (plist-get f :size)) "not known")
                                          (if (equal (plist-get f :is) "file") "" (concat ", " (plist-get f :is)))))
      (gossip-status--label-fact key)
      (gossip-status--fact "State" (gossip-status--fared f) (and (gossip-status--state-p f "failed") 'gossip-warn-face))
      (when-let* ((path (car (plist-get f :paths))))
        (gossip-status--fact "Path" (gossip-ui--line (abbreviate-file-name path))))
      (gossip-status--fact "Left out" (gossip-ui--line (string-join (plist-get f :left-out) "; ")) 'gossip-warn-face)
      (when-let* ((inside (cdr (assoc key gossip-status--inside)))) (gossip-status--inside inside))
      (pcase (cdr (assoc key gossip-status--pictures))
        ((and (pred stringp) why) (gossip-status--fact "Picture" (concat "none: " why) 'gossip-dim-face))
        (`(,width ,height ,image)
         (gossip-status--fact "Picture" (format "%d x %d" width height))
         (gossip-status--more 14 `(show ,image)))))))

(defun gossip-status--inside (what)
  "Add WHAT is in a package."
  (if-let* ((error (plist-get what :error)))
      (gossip-status--fact "Inside" (format "can't be seen: %s" (gossip-ui--line error)) 'gossip-dim-face)
    (let ((some (lambda (key what)
                  (let ((n (or (plist-get what key) 0))
                        (name (substring (symbol-name key) 1 -1)))
                    (unless (and (zerop n) (not (eq key :files))) (format "%d %s%s" n name (if (= n 1) "" "s")))))))
      (gossip-status--fact "Inside" (string-join (delq nil (list (funcall some :files what) (funcall some :programs what) (funcall some :links what)
                                                                 (when (plist-get what :top) (format "all in %s/" (gossip-ui--line (plist-get what :top))))))
                                                 ", ")))
    (seq-doseq (item (seq-take (plist-get what :first) 8))
      (gossip-status--more 14 `(col 30 ,(gossip-ui--line (plist-get item :name)) gossip-dim-face)
                           `(run ,(cond ((plist-get item :to) (concat "→ " (gossip-ui--line (plist-get item :to))))
                                        ((gossip-ui--true (plist-get item :program)) (concat (gossip-ui--size (plist-get item :size)) ", program"))
                                        (t (gossip-ui--size (plist-get item :size))))
                                 gossip-dim-face)))))

;;; Drawing it, with the cursor and all windows staying where they were

(defvar gossip-status--timer nil "What will draw the page again, if something changed.")

(defun gossip-status--draw (&rest _)
  "Draw the page again, if there is one and it is not the same."
  (when gossip-status--timer
    (cancel-timer gossip-status--timer)
    (setq gossip-status--timer nil))
  (when-let* ((buffer (get-buffer gossip-status--name)))
    (with-current-buffer buffer
      (condition-case err
          (let ((lines (gossip-status--page)))
            (unless (equal lines gossip-status--drawn)
              (gossip-status--show lines)))
        (error (message "gossip: cannot draw this: %s" (error-message-string err))))))
  (gossip-sessions--follow))

(defun gossip-status--draw-soon ()
  "Draw the page again in a moment, once for all that happens until then."
  (unless gossip-status--timer
    (setq gossip-status--timer (run-with-timer 0.1 nil #'gossip-status--draw))))

(defun gossip-status--show (lines)
  "Show LINES instead of what is there."
  (let ((places (mapcar (lambda (at) (cons (gossip-status--place (car at)) (cdr at))) (gossip-status--positions)))
        (old gossip-status--drawn) (inhibit-read-only t) deactivate-mark)
    (setq gossip-status--starts (make-hash-table :test #'equal))
    (erase-buffer)
    (dolist (line lines)
      (let ((start (point)) (id (gossip-status--line-id line)) (column 0))
        (when id
          (push nil (cdr (or (gethash id gossip-status--starts) (puthash id (list start) gossip-status--starts)))))
        (pcase-dolist (`(,x ,text ,face ,display) (gossip-status--line-cells line))
          (when (> x column)
            ;; Letters that are wider or narrower than they should be move nothing.
            (insert (propertize (make-string (- x column) ?\s) 'display `(space :align-to ,x))))
          (insert (cond (display (propertize text 'display display 'gossip-picture t))
                        (face (propertize text 'face face))
                        (t text)))
          (setq column (+ x (string-width text))))
        (insert "\n")
        (put-text-property start (point) 'gossip-line line)))
    (set-buffer-modified-p nil)
    (setq gossip-status--drawn lines)
    (let ((left (seq-filter (lambda (id) (gethash id gossip-status--starts)) gossip-status--marked)))
      (when (and gossip-status--marked (null left)) (setq gossip-status--lost t))
      (setq gossip-status--marked left))
    (when-let* ((id (caar (car places))) ((not (gethash id gossip-status--starts))))
      (setq gossip-status--fell (float-time)))
    (pcase-dolist (`(,place . ,move) places)
      (funcall move (gossip-status--find place old)))
    (when hl-line-mode (hl-line-highlight))))

(defun gossip-status--positions ()
  "Positions that have to stay where they are, each with what moves it."
  (append (list (cons (point) #'goto-char))
          (when (mark t) (list (cons (mark t) (lambda (pos) (set-marker (mark-marker) pos)))))
          (mapcan (lambda (w)
                    ;; Who sees the top goes on seeing it.
                    (list (cons (window-start w) (if (= (window-start w) (point-min)) (lambda (_) (set-window-start w (point-min) t))
                                                   (lambda (pos) (set-window-start w pos t))))
                          (cons (window-point w) (lambda (pos) (set-window-point w pos)))))
                  (get-buffer-window-list nil nil t))
          ;; Windows that come back here later go by these.
          (cl-loop for w in (window-list-1 nil 'nomini t)
                   for seen = (assq (current-buffer) (window-prev-buffers w))
                   append (cl-loop for marker in (cdr seen)
                                   when (and (markerp marker) (marker-position marker))
                                   collect (let ((marker marker)) (cons (marker-position marker) (lambda (pos) (set-marker marker pos))))))))

(defun gossip-status--here (&optional pos)
  "The line at POS, or at point."
  (save-excursion
    (when pos (goto-char pos))
    (get-text-property (line-beginning-position) 'gossip-line)))

(defun gossip-status--place (pos)
  "Describe POS by what is there: (ID LINE COLUMN BEFORE).
That is the COLUMN in the LINE of what has ID, or BEFORE lines before it."
  (save-excursion
    (goto-char pos)
    (when (and (eobp) (not (bobp))) (forward-line -1))
    (let ((column (max 0 (- pos (line-beginning-position)))) (before 0) (line 0) (id nil))
      (beginning-of-line)
      ;; What belongs to nothing stays with what follows.
      (while (and (not (eobp)) (null (setq id (when-let* ((l (gossip-status--here))) (gossip-status--line-id l)))))
        (forward-line 1)
        (setq before (1+ before)))
      (when-let* ((start (car (and id (gethash id gossip-status--starts)))))
        (setq line (count-lines start (point))))
      (list id line column before))))

(defun gossip-status--find (place old)
  "Where PLACE is now.  What it is about was among the lines OLD, but may be gone."
  (pcase-let* ((`(,id ,line ,column ,before) place)
               (is (and id (gethash id gossip-status--starts)))
               (found (or is (gethash (gossip-status--nearest id old) gossip-status--starts))))
    (save-excursion
      (goto-char (or (car found) (point-min)))
      (when is
        (forward-line (min line (1- (length (cdr found)))))
        (while (and (not (gossip-status--stands-p)) (> (point) (car found))) (forward-line -1)))
      (forward-line (- before))
      (min (+ (point) column) (line-end-position)))))

(defun gossip-status--nearest (id old)
  "What there is instead of ID, which was among the lines OLD.
That is the next one of the same section, or else the one before; then
the section itself."
  (let* ((all (cl-loop for l in old
                       for i = (gossip-status--line-id l)
                       when (and i (not (equal i before))) collect (cons i (gossip-status--line-section l))
                       for before = i))
         (after (seq-drop-while (lambda (o) (not (equal (car o) id))) all))
         (section (cdar after))
         (mates (lambda (list) (seq-take-while (lambda (o) (and (equal (cdr o) section) (not (equal (car o) section)))) list)))
         (there (lambda (o) (gethash (car o) gossip-status--starts))))
    (or (car (seq-find there (append (funcall mates after) (funcall mates (reverse (seq-difference all after))))))
        (and (gethash section gossip-status--starts) section)
        "s:needs")))

(defun gossip-status--stands-p (&optional line)
  "Whether the cursor can go to LINE, or to the one it is on."
  (when-let* ((line (or line (gossip-status--here))))
    (and (gossip-status--line-on line) (gossip-status--line-cells line))))

(defun gossip-status--heading-p ()
  "Whether this line is the heading of a section."
  (eq 'section (car (gossip-status--line-on (gossip-status--here)))))

(defun gossip-status--step (n fits)
  "Go to the Nth next line that FITS, or the last; back if N is negative."
  (let ((by (if (< n 0) -1 1)) to)
    (save-excursion
      (beginning-of-line)
      (while (and (/= n 0) (zerop (forward-line by)) (not (eobp)))
        (when (funcall fits)
          (setq to (point) n (- n by)))))
    (when to (goto-char to))))

(defun gossip-status--go (id)
  "Go to the first line about ID."
  (when-let* ((start (car (gethash id gossip-status--starts)))) (goto-char start)))

;;; Keys

(defvar gossip-status-mode-map
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map special-mode-map)
    (pcase-dolist (`(,key . ,command)
                   '(("n" . gossip-status-next) ("p" . gossip-status-previous)
                     ("M-n" . gossip-status-next-section) ("M-p" . gossip-status-previous-section)
                     ("TAB" . gossip-status-toggle) ("<backtab>" . gossip-status-toggle-all) ("RET" . gossip-status-visit)
                     ("m" . gossip-status-mark) ("u" . gossip-status-unmark) ("U" . gossip-status-unmark-all)
                     ("s" . gossip-status-send) ("r" . gossip-status-write)
                     ("a" . gossip-status-accept) ("d" . gossip-status-decline)
                     ("z" . gossip-status-pause) ("x" . gossip-status-stop)
                     ("l" . gossip-status-label) ("M" . gossip-status-group) ("t" . gossip-status-trust)
                     ("/" . gossip-status-filter) ("c" . gossip-status-contacts) ("," . gossip-status-settings)
                     ("y" . gossip-status-copy) ("k" . gossip-status-remove)
                     ("g" . gossip-status-refresh) ("?" . gossip-status-help)))
      (define-key map (kbd key) command))
    map)
  "Keymap for `gossip-status-mode'.")

(define-derived-mode gossip-status-mode special-mode "Gossip"
  "Everything on one page.  \\<gossip-status-mode-map>\\[gossip-status-help] shows what the keys do.
\\{gossip-status-mode-map}"
  (setq-local truncate-lines t)
  (buffer-disable-undo)
  (hl-line-mode 1)
  (add-hook 'window-size-change-functions #'gossip-status--draw nil t))

;;;###autoload
(defun gossip ()
  "Show everything on one page: people, agents, files and messages."
  (interactive)
  (gossip-ensure)
  (let ((new (not (get-buffer gossip-status--name))))
    (pop-to-buffer-same-window (get-buffer-create gossip-status--name))
    (when new
      (gossip-status-mode)
      (setq gossip-status--starts (make-hash-table :test #'equal)))
    (gossip-status--draw)
    (when new
      (goto-char (point-min))
      (gossip-status--step 1 #'gossip-status--stands-p))
    (gossip-ui--fetch)))

;;;###autoload
(define-obsolete-function-alias 'gossip-everyone #'gossip "0.1.0")
;;;###autoload
(define-obsolete-function-alias 'gossip-transfers #'gossip "0.1.0")

(defun gossip-status-refresh ()
  "Ask for everything again, starting the daemon if it is gone."
  (interactive nil gossip-status-mode)
  (gossip-ensure)
  (gossip-status--fetch))

(defun gossip-status--started ()
  "There is a daemon to talk to, maybe another than before."
  (gossip-status--forget)
  (gossip-status--fetch))

(defun gossip-status-next (&optional n)
  "Go to the Nth next line."
  (interactive "p" gossip-status-mode)
  (gossip-status--step (or n 1) #'gossip-status--stands-p))

(defun gossip-status-previous (&optional n)
  "Go to the Nth line before."
  (interactive "p" gossip-status-mode)
  (gossip-status--step (- (or n 1)) #'gossip-status--stands-p))

(defun gossip-status-next-section (&optional n)
  "Go to the Nth next section."
  (interactive "p" gossip-status-mode)
  (gossip-status--step (or n 1) #'gossip-status--heading-p))

(defun gossip-status-previous-section (&optional n)
  "Go to the Nth section before."
  (interactive "p" gossip-status-mode)
  (gossip-status--step (- (or n 1)) #'gossip-status--heading-p))

(defun gossip-status-toggle ()
  "Open or close what the cursor is on."
  (interactive nil gossip-status-mode)
  (when-let* ((line (gossip-status--here)) (on (gossip-status--line-on line)) (id (gossip-status--line-id line)))
    (pcase on
      (`(more . ,section) (gossip-status--older section))
      (`(visit . ,_))
      (_ (let ((open (not (gossip-status--open-p id))))
           (setf (alist-get id gossip-status--fold nil nil #'equal) open)
           (gossip-status--draw)
           (gossip-status--go id)
           (when open
             (pcase on
               (`(person . ,who) (gossip-status--ask-said who))
               (`(file . ,key) (gossip-status--look-at key)))))))))

(defun gossip-status-toggle-all ()
  "Close all sections, or have them as they are at first."
  (interactive nil gossip-status-mode)
  (let ((sections (seq-uniq (cl-loop for l in gossip-status--drawn
                                     when (eq 'section (car (gossip-status--line-on l)))
                                     collect (cons (gossip-status--line-id l) (eq 'open (gossip-status--line-open l)))))))
    (setq gossip-status--fold
          (append (when (seq-some #'cdr sections) (mapcar (lambda (s) (cons (car s) nil)) sections))
                  (seq-remove (lambda (f) (assoc (car f) sections)) gossip-status--fold)))
    (gossip-status--draw)))

(defun gossip-status--older (section)
  "Show more of SECTION, and ask for older ones if there are not enough."
  (let* ((files (equal section "s:files")) (few (+ (gossip-status--so-many section) (* 4 gossip-status--few)))
         (have (length (if files (seq-filter #'gossip-status--keeps-file (gossip-status--settled)) (gossip-status--messages))))
         (before (save-excursion (gossip-status-previous) (gossip-status--line-id (gossip-status--here)))))
    (setf (alist-get section gossip-status--shown nil nil #'equal) few)
    (gossip-status--draw)
    ;; On to the first that is new here, unless it has yet to come.
    (gossip-status--go before)
    (gossip-status--step 1 (lambda () (and (gossip-status--stands-p) (not (equal before (gossip-status--line-id (gossip-status--here)))))))
    (cond ((<= few have))
          ((and files (not gossip-status--files-all))
           (setq gossip-status--files-limit (min gossip-status--most (* 2 gossip-status--files-limit)))
           (gossip-status--ask-files))
          ((not (or files gossip-status--recent-all (eq (car gossip-status--only) 'words)))
           (gossip-status--ask-older)))))

(defun gossip-status--ask-said (id)
  "Ask what was said last with ID."
  (gossip-ui--ask 'msg/history (append (gossip-talks--which id) '(:limit 6))
                  (lambda (messages)
                    (setf (alist-get id gossip-status--said nil nil #'equal) (nreverse (seq-filter #'gossip-ui--shown-p messages)))
                    (gossip-status--draw))
                  #'ignore))

(defun gossip-status--look-at (key)
  "Ask for what there is to see of the file with KEY."
  (when-let* ((f (gossip-status--file-with key)))
    (let ((path (gossip-status--place-of f)) (name (downcase (plist-get f :name))))
      ;; The daemon has a package as long as it is on offer or on its way.
      (when-let* (((gossip-ui--true (plist-get f :package)))
                  ((not (gossip-ui--true (plist-get f :unpacked))))
                  ((not (assoc key gossip-status--inside)))
                  (what (cond ((gossip-status--state-p f "asked") (list :id (plist-get f :offer-id)))
                              ((and (gossip-status--ours-to-stop-p f) (plist-get f :transfer-id)) (list :id (plist-get f :transfer-id)))
                              (path (list :path path)))))
        (cl-flet ((show (what) (setf (alist-get key gossip-status--inside nil nil #'equal) what) (gossip-status--draw)))
          (gossip-ui--ask 'file/inside what #'show (lambda (err) (show (list :error (plist-get err :message)))))))
      (when (and path (string-match-p "\\.\\(?:png\\|jpe?g\\|gif\\|webp\\)\\'" name) (not (assoc key gossip-status--pictures)))
        (cl-flet ((show (what)
                    ;; ponytail: the last twenty; by size if somebody misses more
                    (setq gossip-status--pictures (seq-take (cons (cons key what) gossip-status--pictures) 20))
                    (gossip-status--draw)))
          (if (not (gossip-ui--graphic-p)) (show "this Emacs can't show pictures here")
            (gossip-ui--ask 'file/preview (list :key key :width 480 :height 320)
                            (lambda (v)
                              (show (or (ignore-errors
                                          (list (elt (plist-get v :of) 0) (elt (plist-get v :of) 1)
                                                (create-image (base64-decode-string (plist-get v :data)) 'png t :ascent 'center)))
                                        "it can't be read")))
                            (lambda (err) (show (gossip-ui--line (string-remove-prefix "no preview: " (plist-get err :message))))))))))))

;; What the keys act on

(defun gossip-status--chosen ()
  "What is marked, or else what the cursor is on."
  ;; They mean what they marked, not what the cursor happens to be on.
  (when gossip-status--lost
    (setq gossip-status--lost nil)
    (user-error "What you marked is not on the page any more"))
  (delq nil
        (if gossip-status--marked
            (seq-uniq (cl-loop for l in gossip-status--drawn
                               when (member (gossip-status--line-id l) gossip-status--marked) collect (gossip-status--line-on l)))
          (list (when-let* ((line (gossip-status--here))) (gossip-status--line-on line))))))

(defun gossip-status--who (on)
  "The addresses of those that ON, a list, is about."
  (seq-filter #'gossip-ui--person
              (seq-uniq
               (mapcan (lambda (on)
                         (pcase on
                           (`(person . ,id) (list id))
                           (`(session . ,id) (list (plist-get (gossip-sessions--with id) :agent)))
                           (`(file . ,key) (when-let* ((f (gossip-status--file-with key))) (list (gossip-status--other f))))
                           (`(message . ,key)
                            (when-let* ((m (gossip-status--message-with key)))
                              (list (if (gossip-ui--mine-p m) (gossip-ui--to m) (gossip-ui--from m)))))
                           (`(section . ,id) (copy-sequence (plist-get (gossip-status--group-with id) :members)))))
                       on))))

(defun gossip-status--sessions-in (on)
  "The sessions in ON."
  (delq nil (mapcar (lambda (on) (and (eq (car on) 'session) (gossip-sessions--with (cdr on)))) on)))

(defun gossip-status--group-with (section)
  "The group whose lines are in SECTION."
  (seq-find (lambda (g) (equal section (concat "g:" (plist-get g :name)))) gossip-status--groups))

(defun gossip-status--somebody (on)
  "The addresses of those that ON is about, of which there has to be one."
  (or (gossip-status--who on)
      (user-error (if (and (eq (caar on) 'session) (null (cdr on)))
                      "That session has to be used in its terminal: no agent of gossip runs in it"
                    "Go to the line of somebody first, or mark several with m"))))

(defun gossip-status--files-in (on)
  "The files in ON."
  (delq nil (mapcar (lambda (on) (and (eq (car on) 'file) (gossip-status--file-with (cdr on)))) on)))

(defun gossip-status--join (names &optional all)
  "NAMES in words: ALL, or as many as are read at a glance."
  (let ((names (if (and (not all) (length> names 6)) (append (seq-take names 5) (list (format "%d more" (- (length names) 5)))) names)))
    (if (cdr names) (format "%s and %s" (string-join (butlast names) ", ") (car (last names)))
      (or (car names) ""))))

(defun gossip-status--names (ids &optional all)
  "What those with IDS, people or files, are called.
ALL of them are named where something goes to them: that can't be taken back."
  (gossip-status--join (mapcar (lambda (id) (or (plist-get (gossip-status--file-with id) :name) (gossip-ui--called id id))) ids) all))

(defun gossip-status--do (method params &optional said)
  "Ask the daemon for METHOD with PARAMS, and say SAID once it is done."
  (gossip-ensure)
  (gossip-ui--ask method params (if said (lambda (_) (gossip-ui--tell said)) #'ignore)))

;; Marks

(defun gossip-status--mark-here (yes)
  "Mark what the cursor is on if YES, or don't any more, and go to the next."
  (let* ((line (gossip-status--here)) (id (and line (gossip-status--line-id line))))
    (when (and id (memq (car (gossip-status--line-on line)) '(person session file message)))
      (setq gossip-status--marked (append (remove id gossip-status--marked) (and yes (list id))))
      (when yes (setq gossip-status--lost nil))
      (gossip-status--draw)
      (gossip-status--step 1 (lambda () (and (gossip-status--stands-p) (not (equal id (gossip-status--line-id (gossip-status--here))))))))))

(defun gossip-status-mark ()
  "Mark this line; the keys then act on all that are marked."
  (interactive nil gossip-status-mode)
  (gossip-status--mark-here t))

(defun gossip-status-unmark ()
  "Don't have this line marked any more."
  (interactive nil gossip-status-mode)
  (gossip-status--mark-here nil))

(defun gossip-status-unmark-all ()
  "Have nothing marked."
  (interactive nil gossip-status-mode)
  (setq gossip-status--marked nil gossip-status--lost nil)
  (gossip-status--draw))

;; Looking and writing

(defun gossip-status-visit ()
  "Open the conversation or the file that the cursor is on."
  (interactive nil gossip-status-mode)
  (pcase (when-let* ((line (gossip-status--here))) (gossip-status--line-on line))
    (`(person . ,id) (gossip-ui--open id))
    (`(session . ,id) (gossip-sessions--open-it id))
    (`(message . ,key) (when-let* ((m (gossip-status--message-with key))) (gossip-ui--open (gossip-ui--page m))))
    (`(visit ,function ,argument) (funcall function argument))
    (`(file . ,key)
     (when-let* ((f (gossip-status--file-with key)))
       (cond ((gossip-status--state-p f "asked") (gossip-status--accepting f))
             ((gossip-status--place-of f) (find-file (gossip-status--place-of f)))
             ((gossip-ui--true (plist-get f :gone)) (user-error "%s is not there any more" (plist-get f :name)))
             (t (user-error "%s is not on this computer" (plist-get f :name))))))
    (_ (gossip-status-toggle))))

(defun gossip-status-write ()
  "Write to whoever the line is about, or to each that is marked.
Each gets an ordinary message, and isn't told about the others.
To a session it goes as if you had typed it there."
  (interactive nil gossip-status-mode)
  (let* ((on (gossip-status--chosen)) (all (gossip-status--sessions-in on))
         (sessions (seq-remove #'gossip-sessions--no all))
         (rest (seq-remove (lambda (on) (and (eq (car on) 'session) (memq (gossip-sessions--with (cdr on)) sessions))) on))
         (to (cond ((and sessions (null (gossip-status--who rest))) nil)
                   ((and all (null (cdr on)) (null (gossip-status--who on))) (user-error "%s" (gossip-sessions--no (car all))))
                   (t (gossip-status--somebody rest))))
         (names (append (mapcar (lambda (s) (gossip-ui--line (plist-get s :name))) sessions)
                        (when to (list (gossip-status--names to t)))))
         (body (string-trim (read-string (format "To %s%s: " (gossip-status--join names t)
                                                 (cond ((null sessions) "") (to ", a session as if you had typed it there") (t ", as if you had typed it there")))))))
    (unless (string-empty-p body)
      (setq gossip-status--marked nil)
      (gossip-status--draw)
      (gossip-ensure)
      (dolist (s sessions)
        (gossip-sessions--tell s body))
      (dolist (id to)
        (gossip-status--do 'msg/send (list :to id :kind "chat" :body body))))))

(defun gossip-status-copy ()
  "Copy the address, the path, or the code or link in the message at point."
  (interactive nil gossip-status-mode)
  (let ((what (pcase (car (gossip-status--chosen))
                (`(person . ,id) id)
                (`(file . ,key) (let ((f (gossip-status--file-with key))) (or (car (plist-get f :paths)) (plist-get f :name))))
                (`(message . ,key) (let ((m (gossip-status--message-with key)))
                                     (or (car (gossip-rich-copies (gossip-ui--rich m))) (plist-get m :body)))))))
    (unless what (user-error "There is nothing to copy on this line"))
    (kill-new what)
    (message "Copied: %s" (gossip-status--clip (gossip-ui--line what) 60))))

(defun gossip-status-remove ()
  "Remove the contact, or forget the agent of yours, that the cursor is on."
  (interactive nil gossip-status-mode)
  (pcase (car (gossip-status--chosen))
    (`(person . ,id) (gossip-remove-contact (gossip-ui--person id)))
    (_ (user-error "Go to the line of a contact or an agent first"))))

(defun gossip-status-trust ()
  "Let somebody give an agent of yours work for a while, or end that."
  (interactive nil gossip-status-mode)
  (gossip-trust (car (gossip-status--somebody (gossip-status--chosen)))))

(defun gossip-status-filter ()
  "Show only what has to do with a label, a group, a person or some words.
If that is what is shown, show everything again."
  (interactive nil gossip-status-mode)
  (gossip-status--filter
   (if gossip-status--only ""
     (let ((minibuffer-local-completion-map (make-composed-keymap nil minibuffer-local-completion-map)))
       ;; Words have spaces between them; TAB is enough to complete with.
       (dolist (key '(" " "?")) (define-key minibuffer-local-completion-map key #'self-insert-command))
       (completing-read "Show only this label, group or person, or what has these words: "
                        (append (mapcar #'car gossip-status--labels) (mapcar (lambda (g) (plist-get g :name)) gossip-status--groups)
                                (mapcar #'gossip-ui--name gossip-ui--people)))))))

(defun gossip-status--filter (typed)
  "Show only what has to do with TYPED, or everything if that is empty."
  (let* ((typed (string-trim typed)) (old gossip-status--drawn) (whole gossip-status--whole)
         (named (lambda (name) (string= (downcase name) (downcase typed)))))
    (if (string-empty-p typed)
        (when whole
          (pcase-let ((`(,fold ,shown ,marked ,place ,lines) whole))
            (setq gossip-status--only nil gossip-status--found nil gossip-status--whole nil
                  gossip-status--fold fold gossip-status--shown shown gossip-status--marked marked)
            (gossip-status--draw)
            (goto-char (gossip-status--find place lines))))
      (setq gossip-status--whole (list gossip-status--fold gossip-status--shown gossip-status--marked (gossip-status--place (point)) old)
            gossip-status--fold nil gossip-status--shown nil gossip-status--marked nil gossip-status--found nil
            gossip-status--only
            (or (when-let* ((l (seq-find (lambda (l) (funcall named (car l))) gossip-status--labels))) (cons 'label (car l)))
                (when-let* ((g (seq-find (lambda (g) (funcall named (plist-get g :name))) gossip-status--groups))) (cons 'group (plist-get g :name)))
                (when-let* ((p (seq-find (lambda (p) (funcall named (gossip-ui--name p))) gossip-ui--people))) (cons 'person (plist-get p :id)))
                (cons 'words typed)))
      (gossip-status--draw)
      ;; What they look for may be older than what is here.
      (unless gossip-status--files-all
        (setq gossip-status--files-limit gossip-status--most)
        (gossip-status--ask-files))
      (goto-char (point-min))
      (when-let* ((window (get-buffer-window))) (set-window-start window (point)))
      (gossip-status--step 1 #'gossip-status--stands-p)
      (when (eq (car gossip-status--only) 'words)
        (let ((only gossip-status--only) (buffer (current-buffer)))
          (gossip-ui--ask 'msg/search (list :text typed :limit gossip-status--most)
                          (lambda (messages)
                            (when (buffer-live-p buffer)
                              (with-current-buffer buffer
                                ;; Unless something else is shown by now.
                                (when (eq only gossip-status--only)
                                  (setq gossip-status--found (nreverse (append messages nil)))
                                  (gossip-status--draw)))))))))))

;; Files for you, and those on their way

(defun gossip-status--offer ()
  "The offer that is marked or at point, or else the oldest one."
  (let ((files (gossip-status--files-in (gossip-status--chosen))))
    (or (if files (seq-find (lambda (f) (gossip-status--state-p f "asked")) files) (car (gossip-status--offers)))
        (user-error "No file is waiting for an answer"))))

(defun gossip-status--that-ask ()
  "The ids of the sessions, marked or at point, that ask something."
  (cl-loop for (kind . id) in (gossip-status--chosen)
           when (and (eq kind 'session) (plist-get (gossip-sessions--with id) :ask)) collect id))

(defun gossip-status-accept ()
  "Answer what a session asks, or save the file that is offered."
  (interactive nil gossip-status-mode)
  (if-let* ((ids (gossip-status--that-ask))) (gossip-answer ids)
    (gossip-status--accepting (gossip-status--offer))))

(defun gossip-status-decline ()
  "Decline the file at point, or those that are marked; their senders are told.
Or refuse what a session asks.  Anywhere else, ask about the oldest file."
  (interactive nil gossip-status-mode)
  (gossip-status--steady)
  (let ((files (seq-filter (lambda (f) (gossip-status--state-p f "asked")) (gossip-status--files-in (gossip-status--chosen))))
        (sessions (gossip-status--that-ask)))
    ;; The menu says which file it is.
    (if (not (or files sessions)) (gossip-status--accepting (gossip-status--offer))
      ;; These first: if they can't be refused now, nothing happens.
      (when sessions (gossip-answer-refuse sessions))
      (mapc #'gossip-status--decline files)
      (setq gossip-status--marked nil)
      (gossip-status--draw))))

(defun gossip-status--steady ()
  "What was under the cursor a moment ago is meant, not what came there since."
  (when (and (null gossip-status--marked) (< (- (float-time) gossip-status--fell) 1))
    (setq gossip-status--fell (float-time))
    (user-error "What you pointed at is gone")))

(defun gossip-status--decline (f)
  "Decline F, which is offered."
  (gossip-status--do 'file/respond (list :id (plist-get f :offer-id) :accept :json-false) (format "Declined %s" (plist-get f :name))))

(defun gossip-status--accepting (f)
  "Ask what to do with F, which is offered."
  (let* ((id (plist-get f :offer-id)) (with (gossip-ui--account (gossip-ui--from f))) (from (gossip-ui--called with (plist-get f :from-name)))
         (yes (lambda (unpack &rest more)
                (gossip-status--do 'file/respond (append (list :id id :accept t :unpack (if unpack t :json-false)) more)))))
    (gossip-ui--choose
     (format "%s, %s, from %s" (plist-get f :name) (gossip-ui--size (plist-get f :size)) from)
     `(("a" "Save it" "in the folder for received files" ,(lambda () (funcall yes nil)))
       ("e" "Save it somewhere else" ""
        ,(lambda () (funcall yes nil :dir (expand-file-name (read-directory-name (format "Save %s in: " (plist-get f :name)))))))
       ,@(when (gossip-ui--true (plist-get f :package))
           `(("u" "Save it and unpack it" "" ,(lambda () (funcall yes t)))
             ("w" ,(format "Always unpack packages from %s" from) "this one too"
              ,(lambda ()
                 (gossip-status--do 'contact/setUnpack (list :id with :on t) (format "Packages from %s are unpacked without asking" from))
                 (funcall yes t)))))
       ("s" ,(format "Always save files from %s" from) "this one too"
        ,(lambda ()
           (gossip-status--do 'config/setContactFilePolicy (list :id with :policy "accept") (format "Files from %s are saved without asking" from))
           (funcall yes nil)))
       ("d" "Decline it" "they are told" ,(lambda () (gossip-status--decline f)))))))

(defun gossip-status-pause ()
  "Hold back what you are sending, or let it go on."
  (interactive nil gossip-status-mode)
  (gossip-status--hold (lambda (f) (if (gossip-status--state-p f "paused") 'transfer/resume 'transfer/pause))))

(defun gossip-status-stop ()
  "Stop sending something, for good; or what a session does."
  (interactive nil gossip-status-mode)
  ;; It can't be taken back, and wasn't meant for the next one.
  (gossip-status--steady)
  (let* ((on (gossip-status--chosen)) (sessions (gossip-status--sessions-in on)))
    (when (or (null sessions) (gossip-status--files-in on))
      (gossip-status--hold (lambda (_) 'transfer/stop)))
    (when sessions (gossip-sessions--stop sessions)))
  (setq gossip-status--marked nil)
  (gossip-status--draw))

(defun gossip-status--hold (does)
  "Ask for what DOES says about each file that is chosen and ours to hold back."
  (let ((files (gossip-status--files-in (gossip-status--chosen))))
    (unless files (user-error "Go to a transfer first"))
    (unless (seq-some #'gossip-status--ours-to-stop-p files)
      (let* ((f (car files)) (name (plist-get f :name)))
        (cond ((gossip-status--state-p f "asked") (user-error "%s waits for your answer: a accepts it, d declines it" name))
              ((not (gossip-status--under-way-p f)) (user-error "%s is not on its way" name))
              (t (user-error "%s sends %s, and only they can hold it back" (gossip-ui--called (gossip-ui--from f) (plist-get f :from-name)) name)))))
    (dolist (f (seq-filter #'gossip-status--ours-to-stop-p files))
      (gossip-status--do (funcall does f) (list :id (plist-get f :transfer-id))))))

;; Sending

(defun gossip-status-send ()
  "Send the files that are chosen, or something to those who are."
  (interactive nil gossip-status-mode)
  (let* ((on (gossip-status--chosen)) (files (gossip-status--files-in on)) (paths (delq nil (mapcar #'gossip-status--place-of files))))
    (cond (paths (gossip-status--sending paths nil))   ; not back to whoever sent it, unless they are chosen
          (files (user-error "That file is not on this computer"))
          (t (let* ((who (gossip-status--who on)) (to (seq-remove #'gossip-ui--ours-p who)))
               (when (and who (null to))
                 (user-error "Your agents are on this computer: just tell them where the file is"))
               (gossip-status--sending (list (gossip-status--read-path to)) to))))))

(defun gossip-status--read-path (to)
  "Ask what to send TO those."
  (directory-file-name (expand-file-name (read-file-name (if to (format "Send %s which file or folder? " (gossip-status--names to)) "Send which file or folder? ")
                                                         nil nil t))))

(defun gossip-status--sending (paths to)
  "Show what sending PATHS TO those would do, before it is done."
  (let ((form (list :paths paths :to to :package t :ignored t :about nil)))
    (when (gossip-status--folder form)
      (gossip-ui--ask 'file/look (list :path (car paths))
                      (lambda (about) (plist-put form :about about) (gossip-ui--menu-again))
                      #'ignore))
    (gossip-status--form form)))

(defun gossip-status--folder (form)
  "The folder that FORM would send, if that is all it sends."
  (pcase (plist-get form :paths) (`(,one) (and (file-directory-p one) one))))

(defun gossip-status--form-title (form)
  "What FORM would send, how much that is, and to whom."
  (let* ((paths (plist-get form :paths)) (to (plist-get form :to)) (about (plist-get form :about))
         (about (if (and (plist-get form :package) (plist-get form :ignored)) (plist-get about :kept) about))
         (files (plist-get about :files))
         (away (seq-remove (lambda (id) (gossip-ui--true (plist-get (gossip-ui--person id) :online))) to)))
    (concat (format "Send %s to %s"
                    (gossip-status--join (mapcar (lambda (p) (gossip-ui--line (concat (file-name-nondirectory p) (if (gossip-status--folder form) "/" "")))) paths))
                    (if to (gossip-status--names to t) "nobody yet"))
            (when files (format "  %d file%s, %s" files (if (= files 1) "" "s") (gossip-ui--size (plist-get about :size))))
            "\nin " (gossip-ui--line (abbreviate-file-name (or (file-name-directory (car paths)) "")))
            (when away (format "\n%s %s it once back" (gossip-status--names away)
                               (if (cdr away) "are offline and get" "is offline and gets"))))))

(defun gossip-status--form (form)
  "Show FORM, what is about to be sent, and change it until it is right."
  (let* ((people (seq-sort-by (lambda (p) (concat (if (gossip-ui--agent-p p) "1" "0") (downcase (gossip-ui--name p)))) #'string<
                              (seq-remove #'gossip-ui--own-p gossip-ui--people)))
         (to (plist-get form :to))
         (switch (lambda (key) (lambda () (plist-put form key (not (plist-get form key))) (gossip-status--form form)))))
    (gossip-ui--choose
     (lambda () (gossip-status--form-title form))
     `(("RET" "Send it" "" ,(lambda () (gossip-status--send form)))
       ("f" "Another file or folder" ""
        ,(lambda () (gossip-status--sending (list (gossip-status--read-path to)) to)))
       ,@(when (gossip-status--folder form)
           `(("1" "Pack it as one .tar.gz" ,(concat (if (plist-get form :package) "on" "off") "; keeps what can run, links and dates") ,(funcall switch :package))
             ,@(when (plist-get form :package)
                 `(("2" "Leave out what .gitignore names, and .git" ,(if (plist-get form :ignored) "on" "off") ,(funcall switch :ignored))))))
       ,@(mapcar (lambda (p)
                   (let ((id (plist-get p :id)))
                     (list nil (gossip-ui--name p)
                           (concat (if (member id to) "gets it" "") (if (gossip-ui--true (plist-get p :online)) "" " (offline)"))
                           (lambda ()
                             (plist-put form :to (if (member id to) (remove id to) (append to (list id))))
                             (gossip-status--form form)))))
                 people)))))

(defun gossip-status--send (form)
  "Send what FORM says, packed first if it is to be."
  (let ((to (plist-get form :to)) (paths (plist-get form :paths)))
    (unless to
      (gossip-status--form form)
      (user-error "Choose who gets it first, by the letter before their name"))
    (gossip-ensure)
    (setq gossip-status--marked nil)
    (gossip-status--draw)
    (message "Preparing it for %s" (gossip-status--names to))
    (cl-flet ((send (paths) (dolist (id to) (gossip-ui--ask 'blob/send (list :to id :paths (vconcat paths)) #'ignore))))
      (if (not (and (plist-get form :package) (gossip-status--folder form))) (send paths)
        (gossip-ui--ask 'file/pack (list :path (car paths) :ignored (if (plist-get form :ignored) t :json-false))
                        (lambda (reply) (send (list (plist-get reply :path)))))))))

;; Labels and groups

(defun gossip-status-label ()
  "Give those people, agents or files a label, or take it from them."
  (interactive nil gossip-status-mode)
  (let* ((on (gossip-status--chosen))
         (ids (append (mapcar (lambda (f) (plist-get f :key)) (gossip-status--files-in on))
                      (gossip-status--who (seq-remove (lambda (on) (eq (car on) 'file)) on)))))
    (unless ids (user-error "Go to somebody or to a file first"))
    (gossip-ui--choose
     (format "Labels for %s" (gossip-status--names ids))
     `(,@(mapcar (lambda (l)
                   (let* ((name (car l)) (has (seq-count (lambda (id) (assoc name (gossip-status--on id))) ids)) (all (= has (length ids))))
                     (list nil name (cond (all "on") ((> has 0) "on some") (t ""))
                           (lambda () (gossip-status--do 'label/set (list :name name (if all :remove :add) (vconcat ids))))
                           (gossip-status--label-face name))))
                 gossip-status--labels)
       ("+" "Another label" ""
        ,(lambda ()
           (let ((name (string-trim (read-string "A label, of one or a few words: "))))
             (unless (string-empty-p name) (gossip-status--do 'label/set (list :name name :add (vconcat ids)))))))
       ,@(when gossip-status--labels
           `(("=" "Rename, colour or delete a label" "" gossip-status--all-labels)))))))

(defun gossip-status--all-labels ()
  "Choose a label, and what to do with it."
  (unless gossip-status--labels (user-error "There are no labels any more"))
  (gossip-ui--choose "Which label?"
                     (mapcar (lambda (l) (list nil (car l) "" (lambda () (gossip-status--change-label (car l))) (gossip-status--label-face (car l))))
                             gossip-status--labels)))

(defun gossip-status--change-label (name)
  "Choose what to do with the label NAME."
  (gossip-ui--choose
   (format "The label %s" name)
   `(("r" "Rename it" ""
      ,(lambda ()
         (let ((new (string-trim (read-string (format "Another name for the label %s: " name) name))))
           (unless (string-empty-p new) (gossip-status--do 'label/set (list :name name :rename new))))))
     ,@(mapcar (lambda (c) (list nil (car c) "" (lambda () (gossip-status--do 'label/set (list :name name :colour (car c)))) (gossip-ui--colour-face (car c))))
               gossip-ui--colours)
     ("x" "Delete it" "from everything that has it" ,(lambda () (gossip-status--do 'label/set (list :name name :gone t)))))))

(defun gossip-status-group ()
  "Move somebody to a group; on the name of a group, change that."
  (interactive nil gossip-status-mode)
  (let ((on (gossip-status--chosen)))
    (if-let* ((group (and (null (cdr on)) (gossip-status--group-with (cdar on)))))
        (gossip-status--change-group group)
      (gossip-status--move (gossip-status--somebody on)))))

(defun gossip-status--move (ids)
  "Ask where IDS belong."
  (gossip-ui--choose
   (format "Move %s to" (gossip-status--names ids))
   `(,@(mapcar (lambda (g)
                 (let ((name (plist-get g :name)))
                   (if (seq-every-p (lambda (id) (member id (plist-get g :members))) ids)
                       (list nil name "in it now" (lambda () (gossip-status--change-group g)))
                     (list nil name (if (plist-get g :only) "its agents talk only to each other" "")
                           (lambda () (gossip-status--put-into name ids))))))
               gossip-status--groups)
     ("+" "A new group" ""
      ,(lambda ()
         (let ((name (string-trim (read-string (format "A name for the group of %s: " (gossip-status--names ids))))))
           (unless (string-empty-p name) (gossip-status--put-into name ids)))))
     ,@(cl-loop for g in gossip-status--groups
                when (seq-intersection ids (plist-get g :members))
                collect (let ((name (plist-get g :name)) (g g))
                          (list (unless (cdr ids) "-") (format "Out of %s" name) ""
                                (lambda ()
                                  (gossip-status--do 'group/set (list :name name :members (vconcat (seq-difference (plist-get g :members) ids)))
                                                     (format "%s left %s%s" (gossip-status--names ids) name
                                                             (if (and (plist-get g :only) (seq-some #'gossip-ui--ours-p ids))
                                                                 ", and can talk to everyone again" ""))))))))))

(defun gossip-status--put-into (name ids)
  "Put IDS into the group NAME, with those who are in it already."
  (let* ((group (seq-find (lambda (g) (string= (downcase (plist-get g :name)) (downcase name))) gossip-status--groups))
         (name (or (plist-get group :name) name)) (members (plist-get group :members)) (only (plist-get group :only))
         ;; Everybody is in one group at most, so a limit may begin or end here.
         (who (seq-filter (lambda (id) (and (gossip-ui--ours-p id) (not (member id members))
                                            (or only (plist-get (gossip-status--group-of id) :only))))
                          ids)))
    (setq gossip-status--marked nil)
    (gossip-status--draw)
    (gossip-status--do 'group/set (list :name name :members (vconcat (seq-uniq (append members ids))))
                       (when who
                         (if only (format "%s now %s only to others in %s, and to you" (gossip-status--names who) (if (cdr who) "talk" "talks") name)
                           (format "%s can talk to everyone again" (gossip-status--names who)))))))

(defun gossip-status--change-group (g)
  "Ask what to do with the group G."
  (let* ((name (plist-get g :name)) (only (plist-get g :only)) (here (seq-filter #'gossip-ui--person (plist-get g :members)))
         (ours (seq-filter #'gossip-ui--ours-p here)))
    (gossip-ui--choose
     (format "%s: %s" name (gossip-status--names here))
     `(("w" "Write to all of them" ""
        ,(lambda ()
           (let ((body (string-trim (read-string (format "To %s: " (gossip-status--names here t))))))
             (unless (string-empty-p body)
               (dolist (id here) (gossip-status--do 'msg/send (list :to id :kind "chat" :body body)))))))
       ;; It can only hold agents of ours.
       ,@(when (or only ours)
           `(("o" "Only among themselves" ,(if only "on" "off")
              ,(lambda ()
                 (gossip-status--do 'group/set (list :name name :only (if only :json-false t))
                                    (if only (format "The agents in %s can talk to everyone again" name)
                                      (format "%s now %s only to others in %s, and to you" (gossip-status--names ours) (if (cdr ours) "talk" "talks") name)))))))
       ("n" "Another name" ""
        ,(lambda ()
           (let ((new (string-trim (read-string (format "Another name for %s: " name) name))))
             (unless (string-empty-p new) (gossip-status--do 'group/set (list :name name :rename new))))))
       ("x" "Break up" ""
        ,(lambda ()
           (gossip-status--do 'group/set (list :name name :members [])
                              (format "%s is broken up; %s" name (if only "its agents can talk to everyone again" "everyone in it stays")))))))))

;; Contacts and settings

(defun gossip-status-contacts ()
  "Add people and agents, or change what one is called."
  (interactive nil gossip-status-mode)
  (let ((p (gossip-ui--person (car (gossip-status--who (gossip-status--chosen))))))
    (gossip-ui--choose
     "Contacts and agents"
     `(("a" "Add somebody by their ticket" "" ,(lambda () (call-interactively #'gossip-add-contact)))
       ("t" "Copy my ticket" "to be added" gossip-my-ticket)
       ("g" "Let an agent in" "" gossip-add-agent)
       ("w" "Have messages wake agents" "" gossip-listen)
       ("i" "Copy my id" "" gossip-show-node-id)
       ,@(when p
           `(("n" ,(format "Another name for %s" (gossip-ui--name p)) "only you see it"
              ,(lambda () (gossip-name-contact p (gossip-ui--read-name p))))
             ,@(when (or (gossip-ui--own-p p) (gossip-ui--human-p p))
                 `(("k" ,(format "%s %s" (if (gossip-ui--own-p p) "Forget" "Remove") (gossip-ui--name p)) ""
                    ,(lambda () (gossip-remove-contact p)))))))))))

(defun gossip-status-settings ()
  "Change your name, where files are saved, and whose are."
  (interactive nil gossip-status-mode)
  (let ((p (gossip-ui--person (gossip-ui--account (car (gossip-status--who (gossip-status--chosen)))))))
    (gossip-ui--choose
     "Settings"
     `(("n" "My name" ,gossip-status--me ,(lambda () (call-interactively #'gossip-set-name) (gossip-status--fetch)))
       ("d" "Folder for received files" "" ,(lambda () (call-interactively #'gossip-set-downloads-directory)))
       ("b" "Back up my profile" "" ,(lambda () (call-interactively #'gossip-export-profile)))
       ("c" "Allow here what Claude asks to do" ,(if gossip-answer--approving "on" "off") ,#'gossip-answer-switch)
       ("1" "Files from everyone: ask me" "" ,(lambda () (gossip-set-file-policy "ask")))
       ("2" "Files from everyone: save them" "" ,(lambda () (gossip-set-file-policy "accept")))
       ("3" "Files from everyone: don't take them" "" ,(lambda () (gossip-set-file-policy "reject")))
       ,@(when p
           (let ((name (gossip-ui--name p)) (unpacks (gossip-ui--true (plist-get p :unpacks))))
             `(,@(mapcar (pcase-lambda (`(,key ,rule ,what))
                           (list key (format "Files from %s: %s" name what) (if (equal (plist-get p :files) rule) "now" "")
                                 (lambda () (gossip-set-contact-file-policy p rule) (gossip-ui--refresh))))
                         '(("4" "ask" "ask me") ("5" "accept" "save them") ("6" "reject" "don't take them")))
               ("u" ,(format "Unpack packages from %s" name) ,(if unpacks "on" "off")
                ,(lambda ()
                   (gossip-status--do 'contact/setUnpack (list :id (plist-get p :id) :on (if unpacks :json-false t))
                                      (format "Packages from %s are %s" name (if unpacks "saved as they come" "unpacked without asking"))))))))))))

(transient-define-prefix gossip-status-help ()
  "What the keys do on the page with everything."
  [["This line, or all marked"
    ("RET" "open the conversation or file" gossip-status-visit)
    ("TAB" "show more of it here" gossip-status-toggle)
    ("r" "write to them" gossip-status-write)
    ("l" "labels" gossip-status-label)
    ("M" "move to a group" gossip-status-group)
    ("t" "let them give an agent work" gossip-status-trust)
    ("k" "remove" gossip-status-remove)
    ("y" "copy" gossip-status-copy)]
   ["Files"
    ("s" "send" gossip-status-send)
    ("a" "accept; answer a session" gossip-status-accept)
    ("d" "decline; refuse" gossip-status-decline)
    ("z" "pause, or go on" gossip-status-pause)
    ("x" "stop" gossip-status-stop)]
   ["Move and mark"
    ("n" "next line" gossip-status-next :transient t)
    ("p" "previous line" gossip-status-previous :transient t)
    ("M-n" "next section" gossip-status-next-section :transient t)
    ("M-p" "previous section" gossip-status-previous-section :transient t)
    ("m" "mark" gossip-status-mark :transient t)
    ("u" "unmark" gossip-status-unmark :transient t)
    ("U" "unmark all" gossip-status-unmark-all)]
   ["Page"
    ("/" "show only some" gossip-status-filter)
    ("<backtab>" "open or close everything" gossip-status-toggle-all)
    ("c" "contacts, agents, my ticket" gossip-status-contacts)
    ("," "settings" gossip-status-settings)
    ("g" "ask again" gossip-status-refresh)
    ("q" "close" quit-window)]])

(provide 'gossip-status)
;;; gossip-status.el ends here
